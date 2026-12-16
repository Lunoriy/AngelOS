//! Minimal AF_INET SOCK_STREAM socket table on top of the kernel network stack.
//!
//! The receive path is polled: `handle_segment` is called from `net::poll`.
//! Blocking connect, accept, send and receive enter the scheduler with
//! `sched::sleep_ms(1)` between network polls, so another thread can run.
//! Non-blocking descriptors return `-EAGAIN` when the operation would wait.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, Ordering};

use super::ipv4::Ipv4;
use super::tcp_core::{
    self, SocketCore, State, FLAG_ACK, FLAG_FIN, FLAG_PSH, FLAG_RST, FLAG_SYN,
};
use crate::linux_syscall::{
    EADDRINUSE, EADDRNOTAVAIL, EAGAIN, EBADF, ECONNREFUSED, ECONNRESET, EINVAL, EMFILE,
    ENOTCONN, ETIMEDOUT, SockAddrIn,
};
use crate::sync::SpinLock;

pub const MAX_SOCKETS: usize = 32;
const SYN_RETRY_MS: u64 = 500;
const OPERATION_TIMEOUT_MS: u64 = 5000;
const RECV_BUFFER_MAX: usize = 64 * 1024;
const MAX_BACKLOG: usize = 16;

static SOCKETS: SpinLock<[Option<SocketEntry>; MAX_SOCKETS]> =
    SpinLock::new([const { None }; MAX_SOCKETS]);
static NEXT_PORT: AtomicU16 = AtomicU16::new(49152);
static NEXT_ISN: AtomicU16 = AtomicU16::new(1);

struct SocketEntry {
    owner: usize,
    core: SocketCore,
    nonblocking: bool,
    listener: bool,
    backlog: usize,
    accept_queue: Vec<usize>,
    recv_buf: Vec<u8>,
    peer_closed: bool,
    parent_listener: Option<usize>,
    last_syn_ms: u64,
}

impl SocketEntry {
    fn new(owner: usize, core: SocketCore, nonblocking: bool, listener: bool) -> Self {
        Self {
            owner,
            core,
            nonblocking,
            listener,
            backlog: 1,
            accept_queue: Vec::new(),
            recv_buf: Vec::new(),
            peer_closed: false,
            parent_listener: None,
            last_syn_ms: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct Reply {
    core: SocketCore,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
}

fn initial_sequence(port: u16) -> u32 {
    let salt = NEXT_ISN.fetch_add(1, Ordering::Relaxed) as u32;
    let base = (super::now_us() as u32 ^ ((port as u32) << 16)).wrapping_mul(2654435761);
    base ^ salt
}

fn port_in_use(table: &[Option<SocketEntry>; MAX_SOCKETS], port: u16) -> bool {
    table.iter().any(|slot| {
        slot.as_ref()
            .map(|entry| entry.core.local_port == port && entry.core.state != State::Created)
            .unwrap_or(false)
    })
}

fn ephemeral_port(table: &[Option<SocketEntry>; MAX_SOCKETS]) -> Option<u16> {
    for _ in 0..4096 {
        let raw = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let port = if raw < 49152 { 49152 } else { raw };
        if !port_in_use(table, port) {
            return Some(port);
        }
    }
    None
}

fn free_slot(table: &[Option<SocketEntry>; MAX_SOCKETS]) -> Option<usize> {
    table.iter().position(|slot| slot.is_none())
}

fn send_core(
    core: &SocketCore,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    payload: &[u8],
) -> bool {
    super::tcp::transmit(core, sequence, acknowledgement, flags, payload)
}

pub fn create(owner: usize, nonblocking: bool) -> Result<usize, i64> {
    let config = super::configuration();
    let mut core = SocketCore::new();
    core.local_ip = config.address;
    let mut table = SOCKETS.lock();
    let slot = free_slot(&table).ok_or(EMFILE)?;
    table[slot] = Some(SocketEntry::new(owner, core, nonblocking, false));
    Ok(slot)
}

pub fn bind(id: usize, ip: Ipv4, port: u16) -> Result<(), i64> {
    let config = super::configuration();
    let ip = if ip == [0, 0, 0, 0] { config.address } else { ip };
    if ip != config.address {
        return Err(EADDRNOTAVAIL);
    }
    let mut table = SOCKETS.lock();
    let port = if port == 0 {
        ephemeral_port(&table).ok_or(EADDRINUSE)?
    } else {
        port
    };
    if port_in_use(&table, port) {
        return Err(EADDRINUSE);
    }
    let entry = table
        .get_mut(id)
        .and_then(|slot| slot.as_mut())
        .ok_or(EBADF)?;
    entry.core.bind(ip, port)
}

pub fn listen(id: usize, backlog: u32) -> Result<(), i64> {
    let config = super::configuration();
    let mut table = SOCKETS.lock();
    let choose_port = {
        let entry = table.get(id).and_then(|slot| slot.as_ref()).ok_or(EBADF)?;
        entry.core.state != State::Listening
            && entry.core.local_port == 0
            && matches!(entry.core.state, State::Created | State::Bound)
    };
    let chosen = if choose_port {
        Some(ephemeral_port(&table).ok_or(EADDRINUSE)?)
    } else {
        None
    };
    let entry = table
        .get_mut(id)
        .and_then(|slot| slot.as_mut())
        .ok_or(EBADF)?;
    if entry.core.state == State::Listening {
        return Ok(());
    }
    if let Some(port) = chosen {
        entry.core.set_local_port(config.address, port);
    }
    entry.core.listen()?;
    entry.listener = true;
    entry.backlog = (backlog as usize).clamp(1, MAX_BACKLOG);
    Ok(())
}

pub fn connect(id: usize, remote_ip: Ipv4, remote_port: u16) -> Result<(), i64> {
    if remote_ip == [0, 0, 0, 0] {
        return Err(EADDRNOTAVAIL);
    }
    let start = super::now_ms();
    let deadline = start.saturating_add(OPERATION_TIMEOUT_MS);
    loop {
        let mut syn: Option<(SocketCore, u32)> = None;
        let nonblocking;
        {
            let mut table = SOCKETS.lock();
            let config = super::configuration();
            let (state, local_port) = {
                let entry = table.get(id).and_then(|slot| slot.as_ref()).ok_or(EBADF)?;
                if entry.listener {
                    return Err(EINVAL);
                }
                if entry.core.state == State::Closed {
                    return Err(entry.core.error.unwrap_or(ECONNRESET));
                }
                if entry.core.is_connected() {
                    return Ok(());
                }
                (entry.core.state, entry.core.local_port)
            };
            let chosen_port = if local_port == 0 && matches!(state, State::Created | State::Bound) {
                Some(ephemeral_port(&table).ok_or(EADDRINUSE)?)
            } else {
                None
            };
            let entry = table
                .get_mut(id)
                .and_then(|slot| slot.as_mut())
                .ok_or(EBADF)?;
            match entry.core.state {
                State::Created | State::Bound => {
                    if let Some(port) = chosen_port {
                        entry.core.set_local_port(config.address, port);
                    }
                    let isn = initial_sequence(entry.core.local_port);
                    entry.core.connect(remote_ip, remote_port, isn)?;
                    entry.last_syn_ms = super::now_ms();
                    syn = Some((entry.core, entry.core.send_seq));
                }
                State::SynSent => {
                    if super::now_ms().saturating_sub(entry.last_syn_ms) >= SYN_RETRY_MS {
                        entry.last_syn_ms = super::now_ms();
                        syn = Some((entry.core, entry.core.send_seq));
                    }
                }
                _ => return Err(EINVAL),
            }
            nonblocking = entry.nonblocking;
        }
        if let Some((core, sequence)) = syn {
            let _ = send_core(&core, sequence, 0, FLAG_SYN, &[]);
        }
        super::poll();
        {
            let table = SOCKETS.lock();
            let entry = table.get(id).and_then(|slot| slot.as_ref()).ok_or(EBADF)?;
            if entry.core.state == State::Closed {
                return Err(entry.core.error.unwrap_or(ECONNREFUSED));
            }
            if entry.core.is_connected() {
                return Ok(());
            }
        }
        if nonblocking {
            return Err(EAGAIN);
        }
        if super::now_ms() >= deadline {
            return Err(ETIMEDOUT);
        }
        crate::sched::sleep_ms(1);
    }
}

pub fn accept(id: usize) -> Result<(usize, Option<SockAddrIn>), i64> {
    let start = super::now_ms();
    let deadline = start.saturating_add(OPERATION_TIMEOUT_MS);
    loop {
        let nonblocking;
        {
            let mut table = SOCKETS.lock();
            let (flag, child) = {
                let entry = table
                    .get_mut(id)
                    .and_then(|slot| slot.as_mut())
                    .ok_or(EBADF)?;
                if !entry.listener || entry.core.state != State::Listening {
                    return Err(EINVAL);
                }
                (entry.nonblocking, entry.accept_queue.pop())
            };
            nonblocking = flag;
            if let Some(child) = child {
                let peer = table
                    .get(child)
                    .and_then(|slot| slot.as_ref())
                    .map(|entry| SockAddrIn {
                        port: entry.core.remote_port,
                        address: entry.core.remote_ip,
                    });
                return Ok((child, peer));
            }
        }
        if nonblocking {
            return Err(EAGAIN);
        }
        if super::now_ms() >= deadline {
            return Err(ETIMEDOUT);
        }
        super::poll();
        crate::sched::sleep_ms(1);
    }
}

pub fn peer(id: usize) -> Option<SockAddrIn> {
    let table = SOCKETS.lock();
    let entry = table.get(id).and_then(|slot| slot.as_ref())?;
    if entry.core.remote_port == 0 && entry.core.remote_ip == [0, 0, 0, 0] {
        return None;
    }
    Some(SockAddrIn {
        port: entry.core.remote_port,
        address: entry.core.remote_ip,
    })
}

pub fn is_nonblocking(id: usize) -> bool {
    SOCKETS
        .lock()
        .get(id)
        .and_then(|slot| slot.as_ref())
        .map(|entry| entry.nonblocking)
        .unwrap_or(false)
}

pub fn send(id: usize, data: &[u8]) -> Result<usize, i64> {
    if data.is_empty() {
        return Ok(0);
    }
    let nonblocking = is_nonblocking(id);
    let deadline = super::now_ms().saturating_add(OPERATION_TIMEOUT_MS);
    let mut sent = 0usize;
    while sent < data.len() {
        let chunk_len = (data.len() - sent).min(tcp_core::MAX_PAYLOAD);
        loop {
            let (core, sequence, acknowledgement) = {
                let table = SOCKETS.lock();
                let entry = table.get(id).and_then(|slot| slot.as_ref()).ok_or(EBADF)?;
                if entry.core.state == State::Closed {
                    return Err(entry.core.error.unwrap_or(ECONNRESET));
                }
                if !entry.core.is_connected() {
                    return Err(ENOTCONN);
                }
                (entry.core, entry.core.send_seq, entry.core.recv_seq)
            };
            if send_core(
                &core,
                sequence,
                acknowledgement,
                FLAG_PSH | FLAG_ACK,
                &data[sent..sent + chunk_len],
            ) {
                let mut table = SOCKETS.lock();
                if let Some(entry) = table.get_mut(id).and_then(|slot| slot.as_mut()) {
                    entry.core.send_seq = entry.core.send_seq.wrapping_add(chunk_len as u32);
                }
                break;
            }
            if nonblocking {
                return Err(EAGAIN);
            }
            if super::now_ms() >= deadline {
                return Err(ETIMEDOUT);
            }
            super::poll();
            crate::sched::sleep_ms(1);
        }
        sent += chunk_len;
    }
    Ok(sent)
}

pub fn recv(id: usize, out: &mut [u8]) -> Result<usize, i64> {
    if out.is_empty() {
        return Ok(0);
    }
    let deadline = super::now_ms().saturating_add(OPERATION_TIMEOUT_MS);
    loop {
        let nonblocking;
        {
            let mut table = SOCKETS.lock();
            let entry = table
                .get_mut(id)
                .and_then(|slot| slot.as_mut())
                .ok_or(EBADF)?;
            if !entry.recv_buf.is_empty() {
                let amount = out.len().min(entry.recv_buf.len());
                out[..amount].copy_from_slice(&entry.recv_buf[..amount]);
                entry.recv_buf.drain(..amount);
                return Ok(amount);
            }
            if entry.core.state == State::Closed {
                if let Some(error) = entry.core.error.take() {
                    return Err(error);
                }
                return Ok(0);
            }
            if entry.peer_closed || entry.core.state == State::CloseWait {
                return Ok(0);
            }
            if !matches!(entry.core.state, State::Established | State::CloseWait) {
                return Err(ENOTCONN);
            }
            nonblocking = entry.nonblocking;
        }
        if nonblocking {
            return Err(EAGAIN);
        }
        super::poll();
        if super::now_ms() >= deadline {
            return Err(ETIMEDOUT);
        }
        crate::sched::sleep_ms(1);
    }
}

/// Dispatch one received TCP segment. Called from `net::poll` with the source
/// address and the IPv4 payload already trimmed to the TCP segment.
pub fn handle_segment(source: Ipv4, payload: &[u8]) {
    let local = super::configuration().address;
    if !tcp_core::verify_checksum(source, local, payload) {
        return;
    }
    let Some(segment) = tcp_core::parse_segment(payload) else {
        return;
    };
    let mut reply: Option<Reply> = None;
    {
        let mut table = SOCKETS.lock();
        let mut connection: Option<usize> = None;
        for (index, slot) in table.iter().enumerate() {
            if let Some(entry) = slot.as_ref() {
                if entry.listener {
                    continue;
                }
                if entry.core.local_port == segment.destination_port
                    && entry.core.remote_port == segment.source_port
                    && entry.core.remote_ip == source
                    && !matches!(entry.core.state, State::Created | State::Bound | State::Listening)
                {
                    connection = Some(index);
                    break;
                }
            }
        }
        if let Some(index) = connection {
            let entry = table[index].as_mut().unwrap();
            let state = entry.core.state;
            if segment.flags & FLAG_RST != 0 {
                entry.core.on_rst();
                entry.peer_closed = true;
            } else if state == State::SynSent {
                if segment.flags & (FLAG_SYN | FLAG_ACK) == (FLAG_SYN | FLAG_ACK)
                    && entry
                        .core
                        .on_synack(segment.sequence, segment.acknowledgement, segment.window)
                {
                    reply = Some(Reply {
                        core: entry.core,
                        sequence: entry.core.send_seq,
                        acknowledgement: entry.core.recv_seq,
                        flags: FLAG_ACK,
                    });
                }
            } else if state == State::SynReceived {
                if segment.flags & FLAG_SYN != 0 && segment.flags & FLAG_ACK == 0 {
                    reply = Some(Reply {
                        core: entry.core,
                        sequence: entry.core.send_seq,
                        acknowledgement: entry.core.recv_seq,
                        flags: FLAG_SYN | FLAG_ACK,
                    });
                } else if segment.flags & FLAG_ACK != 0
                    && entry.core.on_ack(segment.acknowledgement)
                {
                    if let Some(parent) = entry.parent_listener {
                        if let Some(listener) = table[parent].as_mut() {
                            let limit = listener.backlog.max(1);
                            if listener.accept_queue.len() < limit {
                                listener.accept_queue.push(index);
                            }
                        }
                    }
                }
            } else if matches!(state, State::Established | State::CloseWait) {
                if !segment.payload.is_empty() {
                    if entry.core.on_data(segment.sequence, segment.payload.len()) {
                        if entry.recv_buf.len() < RECV_BUFFER_MAX {
                            let room = RECV_BUFFER_MAX - entry.recv_buf.len();
                            let amount = room.min(segment.payload.len());
                            entry.recv_buf.extend_from_slice(&segment.payload[..amount]);
                        }
                    }
                    reply = Some(Reply {
                        core: entry.core,
                        sequence: entry.core.send_seq,
                        acknowledgement: entry.core.recv_seq,
                        flags: FLAG_ACK,
                    });
                }
                if segment.flags & FLAG_FIN != 0 {
                    let fin_sequence = segment.sequence.wrapping_add(segment.payload.len() as u32);
                    if entry.core.on_fin(fin_sequence) {
                        entry.peer_closed = true;
                        reply = Some(Reply {
                            core: entry.core,
                            sequence: entry.core.send_seq,
                            acknowledgement: entry.core.recv_seq,
                            flags: FLAG_ACK,
                        });
                    }
                }
            }
        } else if segment.flags & FLAG_SYN != 0 && segment.flags & FLAG_ACK == 0 {
            let mut listener_index = None;
            for (index, slot) in table.iter().enumerate() {
                if let Some(entry) = slot.as_ref() {
                    if entry.listener
                        && entry.core.state == State::Listening
                        && entry.core.local_port == segment.destination_port
                    {
                        listener_index = Some(index);
                        break;
                    }
                }
            }
            if let Some(listener_index) = listener_index {
                if let Some(slot) = free_slot(&table) {
                    let listener = table[listener_index].as_ref().unwrap();
                    let owner = listener.owner;
                    let local_ip = listener.core.local_ip;
                    let local_port = listener.core.local_port;
                    let isn = initial_sequence(local_port);
                    let child = SocketCore::child_for_syn(
                        local_ip,
                        local_port,
                        source,
                        segment.source_port,
                        segment.sequence,
                        isn,
                    );
                    let mut entry = SocketEntry::new(owner, child, false, false);
                    entry.parent_listener = Some(listener_index);
                    table[slot] = Some(entry);
                    reply = Some(Reply {
                        core: child,
                        sequence: child.send_seq,
                        acknowledgement: child.recv_seq,
                        flags: FLAG_SYN | FLAG_ACK,
                    });
                }
            }
        }
    }
    if let Some(reply) = reply {
        let _ = send_core(
            &reply.core,
            reply.sequence,
            reply.acknowledgement,
            reply.flags,
            &[],
        );
    }
}

/// Close socket `id`, send a best-effort FIN when connected and orphan any
/// listener children so no table entry leaks.
pub fn release(id: usize) {
    let taken = {
        let mut table = SOCKETS.lock();
        let taken = table.get_mut(id).and_then(|slot| slot.take());
        if let Some(entry) = &taken {
            if entry.listener {
                for child_index in 0..table.len() {
                    let remove = table[child_index]
                        .as_ref()
                        .map(|child| child.parent_listener == Some(id))
                        .unwrap_or(false);
                    if remove {
                        table[child_index] = None;
                    }
                }
            }
            for listener in table.iter_mut().filter_map(|slot| slot.as_mut()) {
                if listener.listener {
                    listener.accept_queue.retain(|queued| *queued != id);
                }
            }
        }
        taken
    };
    if let Some(entry) = taken {
        if entry.core.is_connected() {
            let _ = send_core(
                &entry.core,
                entry.core.send_seq,
                entry.core.recv_seq,
                FLAG_FIN | FLAG_ACK,
                &[],
            );
        }
    }
}

pub fn release_owner(owner: usize) {
    let ids: Vec<usize> = {
        let table = SOCKETS.lock();
        table
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                slot.as_ref()
                    .filter(|entry| entry.owner == owner)
                    .map(|_| index)
            })
            .collect()
    };
    for id in ids {
        release(id);
    }
}
