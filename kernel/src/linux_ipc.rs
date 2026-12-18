//! Kernel objects behind the Linux descriptor table: pipes, eventfd and epoll.
//! The dispatcher and the syscall services own blocking and user copies; this
//! module only keeps the shared state under short spinlock sections.

use crate::sync::SpinLock;

const MAX_PIPES: usize = 16;
pub const PIPE_CAPACITY: usize = 4096;
const MAX_EVENTFDS: usize = 32;
const MAX_EPOLLS: usize = 16;
const MAX_UNIX_SOCKETS: usize = 32;
pub const MAX_EPOLL_ENTRIES: usize = 64;

struct Pipe {
    used: bool,
    buffer: [u8; PIPE_CAPACITY],
    head: usize,
    len: usize,
    readers: u16,
    writers: u16,
}

impl Pipe {
    const fn empty() -> Self {
        Self {
            used: false,
            buffer: [0; PIPE_CAPACITY],
            head: 0,
            len: 0,
            readers: 0,
            writers: 0,
        }
    }
}

struct EventFd {
    used: bool,
    counter: u64,
    semaphore: bool,
    refs: u16,
}

impl EventFd {
    const fn empty() -> Self {
        Self {
            used: false,
            counter: 0,
            semaphore: false,
            refs: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub struct EpollEntry {
    pub fd: i32,
    pub events: u32,
    pub data: u64,
}

impl EpollEntry {
    const fn empty() -> Self {
        Self {
            fd: 0,
            events: 0,
            data: 0,
        }
    }
}

struct Epoll {
    used: bool,
    refs: u16,
    entries: [EpollEntry; MAX_EPOLL_ENTRIES],
    count: usize,
}

impl Epoll {
    const fn empty() -> Self {
        Self {
            used: false,
            refs: 0,
            entries: [EpollEntry::empty(); MAX_EPOLL_ENTRIES],
            count: 0,
        }
    }
}

struct Pipes {
    slots: [Pipe; MAX_PIPES],
}

struct EventFds {
    slots: [EventFd; MAX_EVENTFDS],
}

struct Epolls {
    slots: [Epoll; MAX_EPOLLS],
}

static PIPES: SpinLock<Pipes> = SpinLock::new(Pipes {
    slots: [const { Pipe::empty() }; MAX_PIPES],
});
static EVENTFDS: SpinLock<EventFds> = SpinLock::new(EventFds {
    slots: [const { EventFd::empty() }; MAX_EVENTFDS],
});
static EPOLLS: SpinLock<Epolls> = SpinLock::new(Epolls {
    slots: [const { Epoll::empty() }; MAX_EPOLLS],
});

pub struct PipeState {
    pub len: usize,
    pub readers: u16,
    pub writers: u16,
}

pub fn pipe_create() -> Option<u64> {
    let mut table = PIPES.lock();
    for (index, slot) in table.slots.iter_mut().enumerate() {
        if !slot.used {
            slot.used = true;
            slot.head = 0;
            slot.len = 0;
            slot.readers = 1;
            slot.writers = 1;
            return Some(index as u64);
        }
    }
    None
}

pub fn pipe_retain(id: u64, read_end: bool) -> bool {
    let mut table = PIPES.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return false;
    };
    if !slot.used {
        return false;
    }
    if read_end {
        slot.readers = slot.readers.saturating_add(1);
    } else {
        slot.writers = slot.writers.saturating_add(1);
    }
    true
}

pub fn pipe_release(id: u64, read_end: bool) {
    let mut table = PIPES.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return;
    };
    if !slot.used {
        return;
    }
    if read_end {
        slot.readers = slot.readers.saturating_sub(1);
    } else {
        slot.writers = slot.writers.saturating_sub(1);
    }
    if slot.readers == 0 && slot.writers == 0 {
        slot.used = false;
        slot.len = 0;
        slot.head = 0;
    }
}

pub fn pipe_state(id: u64) -> Option<PipeState> {
    let table = PIPES.lock();
    let slot = table.slots.get(id as usize)?;
    if !slot.used {
        return None;
    }
    Some(PipeState {
        len: slot.len,
        readers: slot.readers,
        writers: slot.writers,
    })
}

pub fn pipe_read_into(id: u64, out: &mut [u8]) -> usize {
    let mut table = PIPES.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return 0;
    };
    if !slot.used || out.is_empty() {
        return 0;
    }
    let amount = out.len().min(slot.len);
    for (index, byte) in out.iter_mut().take(amount).enumerate() {
        *byte = slot.buffer[(slot.head + index) % PIPE_CAPACITY];
    }
    slot.head = (slot.head + amount) % PIPE_CAPACITY;
    slot.len -= amount;
    amount
}

pub fn pipe_write_from(id: u64, data: &[u8]) -> usize {
    let mut table = PIPES.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return 0;
    };
    if !slot.used || data.is_empty() {
        return 0;
    }
    let space = PIPE_CAPACITY - slot.len;
    let amount = data.len().min(space);
    for (index, byte) in data.iter().take(amount).enumerate() {
        let tail = (slot.head + slot.len + index) % PIPE_CAPACITY;
        slot.buffer[tail] = *byte;
    }
    slot.len += amount;
    amount
}

pub fn eventfd_create(initial: u32, semaphore: bool) -> Option<u64> {
    let mut table = EVENTFDS.lock();
    for (index, slot) in table.slots.iter_mut().enumerate() {
        if !slot.used {
            slot.used = true;
            slot.counter = initial as u64;
            slot.semaphore = semaphore;
            slot.refs = 1;
            return Some(index as u64);
        }
    }
    None
}

pub fn eventfd_retain(id: u64) -> bool {
    let mut table = EVENTFDS.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return false;
    };
    if !slot.used {
        return false;
    }
    slot.refs = slot.refs.saturating_add(1);
    true
}

pub fn eventfd_release(id: u64) {
    let mut table = EVENTFDS.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return;
    };
    if !slot.used {
        return;
    }
    slot.refs = slot.refs.saturating_sub(1);
    if slot.refs == 0 {
        slot.used = false;
        slot.counter = 0;
    }
}

pub fn eventfd_counter(id: u64) -> Option<u64> {
    let table = EVENTFDS.lock();
    let slot = table.slots.get(id as usize)?;
    if !slot.used {
        return None;
    }
    Some(slot.counter)
}

pub fn eventfd_take(id: u64) -> Option<u64> {
    let mut table = EVENTFDS.lock();
    let slot = table.slots.get_mut(id as usize)?;
    if !slot.used || slot.counter == 0 {
        return Some(0);
    }
    let taken = if slot.semaphore {
        slot.counter -= 1;
        1
    } else {
        let value = slot.counter;
        slot.counter = 0;
        value
    };
    Some(taken)
}

pub fn eventfd_add(id: u64, value: u64) -> Result<(), i64> {
    if value == u64::MAX {
        return Err(crate::linux_syscall::EINVAL);
    }
    let mut table = EVENTFDS.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return Err(crate::linux_syscall::EBADF);
    };
    if !slot.used {
        return Err(crate::linux_syscall::EBADF);
    }
    if u64::MAX - 1 - slot.counter < value {
        return Err(crate::linux_syscall::EAGAIN);
    }
    slot.counter += value;
    Ok(())
}

pub fn epoll_create() -> Option<u64> {
    let mut table = EPOLLS.lock();
    for (index, slot) in table.slots.iter_mut().enumerate() {
        if !slot.used {
            slot.used = true;
            slot.refs = 1;
            slot.count = 0;
            return Some(index as u64);
        }
    }
    None
}

pub fn epoll_retain(id: u64) -> bool {
    let mut table = EPOLLS.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return false;
    };
    if !slot.used {
        return false;
    }
    slot.refs = slot.refs.saturating_add(1);
    true
}

pub fn epoll_release(id: u64) {
    let mut table = EPOLLS.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return;
    };
    if !slot.used {
        return;
    }
    slot.refs = slot.refs.saturating_sub(1);
    if slot.refs == 0 {
        slot.used = false;
        slot.count = 0;
    }
}

pub fn epoll_control(id: u64, op: u64, fd: i32, events: u32, data: u64) -> Result<(), i64> {
    let mut table = EPOLLS.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return Err(crate::linux_syscall::EBADF);
    };
    if !slot.used {
        return Err(crate::linux_syscall::EBADF);
    }
    let existing = slot.entries[..slot.count].iter().position(|entry| entry.fd == fd);
    match op {
        crate::linux_syscall::EPOLL_CTL_ADD => {
            if existing.is_some() {
                return Err(crate::linux_syscall::EEXIST);
            }
            if slot.count >= MAX_EPOLL_ENTRIES {
                return Err(crate::linux_syscall::ENOSPC);
            }
            slot.entries[slot.count] = EpollEntry { fd, events, data };
            slot.count += 1;
            Ok(())
        }
        crate::linux_syscall::EPOLL_CTL_MOD => {
            let Some(index) = existing else {
                return Err(crate::linux_syscall::ENOENT);
            };
            slot.entries[index].events = events;
            slot.entries[index].data = data;
            Ok(())
        }
        crate::linux_syscall::EPOLL_CTL_DEL => {
            let Some(index) = existing else {
                return Err(crate::linux_syscall::ENOENT);
            };
            slot.count -= 1;
            for position in index..slot.count {
                slot.entries[position] = slot.entries[position + 1];
            }
            Ok(())
        }
        _ => Err(crate::linux_syscall::EINVAL),
    }
}

pub fn epoll_entries(id: u64, out: &mut [EpollEntry; MAX_EPOLL_ENTRIES]) -> Option<usize> {
    let table = EPOLLS.lock();
    let slot = table.slots.get(id as usize)?;
    if !slot.used {
        return None;
    }
    let count = slot.count;
    out[..count].copy_from_slice(&slot.entries[..count]);
    Some(count)
}

struct UnixSocket {
    used: bool,
    refs: u16,
    peer: Option<usize>,
    buffer: [u8; PIPE_CAPACITY],
    head: usize,
    len: usize,
}

impl UnixSocket {
    const fn empty() -> Self {
        Self {
            used: false,
            refs: 0,
            peer: None,
            buffer: [0; PIPE_CAPACITY],
            head: 0,
            len: 0,
        }
    }
}

struct UnixSockets {
    slots: [UnixSocket; MAX_UNIX_SOCKETS],
}

static UNIX_SOCKETS: SpinLock<UnixSockets> = SpinLock::new(UnixSockets {
    slots: [const { UnixSocket::empty() }; MAX_UNIX_SOCKETS],
});

#[derive(Clone, Copy)]
pub struct UnixState {
    pub own_len: usize,
    pub peer_len: usize,
    pub peer_open: bool,
}

/// Create a connected AF_UNIX socketpair and return both endpoint ids.
pub fn socketpair_create() -> Option<(u64, u64)> {
    let mut table = UNIX_SOCKETS.lock();
    let mut first = None;
    let mut second = None;
    for (index, slot) in table.slots.iter().enumerate() {
        if !slot.used {
            if first.is_none() {
                first = Some(index);
            } else {
                second = Some(index);
                break;
            }
        }
    }
    let (a, b) = (first?, second?);
    table.slots[a] = UnixSocket {
        used: true,
        refs: 1,
        peer: Some(b),
        buffer: [0; PIPE_CAPACITY],
        head: 0,
        len: 0,
    };
    table.slots[b] = UnixSocket {
        used: true,
        refs: 1,
        peer: Some(a),
        buffer: [0; PIPE_CAPACITY],
        head: 0,
        len: 0,
    };
    Some((a as u64, b as u64))
}

pub fn socketpair_retain(id: u64) -> bool {
    let mut table = UNIX_SOCKETS.lock();
    let Some(slot) = table.slots.get_mut(id as usize) else {
        return false;
    };
    if !slot.used {
        return false;
    }
    slot.refs = slot.refs.saturating_add(1);
    true
}

pub fn socketpair_release(id: u64) {
    let mut table = UNIX_SOCKETS.lock();
    let index = id as usize;
    if index >= MAX_UNIX_SOCKETS || !table.slots[index].used {
        return;
    }
    let slot = &mut table.slots[index];
    slot.refs = slot.refs.saturating_sub(1);
    if slot.refs != 0 {
        return;
    }
    let peer = slot.peer.take();
    table.slots[index] = UnixSocket::empty();
    if let Some(peer) = peer {
        if peer < MAX_UNIX_SOCKETS && table.slots[peer].used {
            table.slots[peer].peer = None;
        }
    }
}

pub fn socketpair_state(id: u64) -> Option<UnixState> {
    let table = UNIX_SOCKETS.lock();
    let slot = table.slots.get(id as usize)?;
    if !slot.used {
        return None;
    }
    let (peer_len, peer_open) = match slot.peer {
        Some(peer) if peer < MAX_UNIX_SOCKETS && table.slots[peer].used => {
            (table.slots[peer].len, true)
        }
        _ => (0, false),
    };
    Some(UnixState {
        own_len: slot.len,
        peer_len,
        peer_open,
    })
}

/// Move bytes into the peer's receive buffer. Returns the number accepted, or
/// -EPIPE when the peer is closed.
pub fn socketpair_push(id: u64, data: &[u8]) -> Result<usize, i64> {
    let mut table = UNIX_SOCKETS.lock();
    let index = id as usize;
    if index >= MAX_UNIX_SOCKETS || !table.slots[index].used {
        return Err(crate::linux_syscall::EBADF);
    }
    let Some(peer) = table.slots[index].peer else {
        return Err(crate::linux_syscall::EPIPE);
    };
    let target = &mut table.slots[peer];
    let space = PIPE_CAPACITY - target.len;
    if space == 0 {
        return Err(crate::linux_syscall::EAGAIN);
    }
    let amount = data.len().min(space);
    let tail = (target.head + target.len) % PIPE_CAPACITY;
    let first = amount.min(PIPE_CAPACITY - tail);
    target.buffer[tail..tail + first].copy_from_slice(&data[..first]);
    if amount > first {
        target.buffer[..amount - first].copy_from_slice(&data[first..amount]);
    }
    target.len += amount;
    Ok(amount)
}

/// Drain bytes from this endpoint's receive buffer.
pub fn socketpair_pop(id: u64, out: &mut [u8]) -> usize {
    let mut table = UNIX_SOCKETS.lock();
    let index = id as usize;
    if index >= MAX_UNIX_SOCKETS || !table.slots[index].used {
        return 0;
    }
    let slot = &mut table.slots[index];
    let amount = out.len().min(slot.len);
    for (offset, byte) in out[..amount].iter_mut().enumerate() {
        *byte = slot.buffer[(slot.head + offset) % PIPE_CAPACITY];
    }
    slot.head = (slot.head + amount) % PIPE_CAPACITY;
    slot.len -= amount;
    amount
}
