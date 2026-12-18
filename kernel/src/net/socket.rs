//! AF_INET TCP/UDP and local socket-pair wrappers around the pure socket table.
//!
//! The receive path is polled: `handle_segment` and `handle_udp` are called
//! from `net::poll`. Blocking connect, accept, send and receive enter the
//! scheduler with `sched::sleep_ms(1)` between network polls, so another thread
//! can run. Non-blocking descriptors return `-EAGAIN` (or `-EINPROGRESS` for a
//! new connect) when the operation would wait.

use alloc::vec::Vec;

use super::ipv6::{self, Ipv6};
use super::socket_core::{
    ClosedSocket, ReadOutcome, SendOutcome, SocketKind, SocketTable, TcpReply,
};
use super::tcp_core::{self, Family, SocketCore, State, FLAG_ACK, FLAG_FIN, FLAG_PSH, FLAG_SYN};
use crate::linux_syscall::{
    EADDRNOTAVAIL, EAGAIN, EBADF, ECONNREFUSED, ECONNRESET, EDESTADDRREQ,
    EHOSTUNREACH, EINPROGRESS, EINVAL, EISCONN, EOPNOTSUPP, EPIPE, ETIMEDOUT, SockAddrIn,
};
use crate::sync::SpinLock;

pub const MAX_SOCKETS: usize = super::socket_core::MAX_SOCKETS;
const OPERATION_TIMEOUT_MS: u64 = 5000;

static SOCKETS: SpinLock<SocketTable> = SpinLock::new(SocketTable::new());

fn config_ip() -> [u8; 4] {
    super::configuration().address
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

fn send_fin(core: &SocketCore) {
    let _ = send_core(
        core,
        core.send_seq,
        core.recv_seq,
        FLAG_FIN | FLAG_ACK,
        &[],
    );
}

fn send_closed(closed: Vec<ClosedSocket>) {
    for item in closed {
        if item.send_fin {
            send_fin(&item.core);
        }
    }
}

pub fn create(owner: usize, datagram: bool, nonblocking: bool) -> Result<usize, i64> {
    let kind = if datagram {
        SocketKind::Udp
    } else {
        SocketKind::Tcp
    };
    let ip = config_ip();
    SOCKETS.lock().create(owner, kind, nonblocking, ip)
}

/// Create an IPv6 TCP socket for kernel-internal users. The syscall layer keeps
/// its AF_INET sockets; the two families never share an endpoint.
pub fn create_v6(owner: usize, nonblocking: bool) -> Result<usize, i64> {
    let local = super::ipv6_global()
        .or_else(super::ipv6_link_local)
        .unwrap_or(ipv6::UNSPECIFIED);
    SOCKETS.lock().create_v6(owner, nonblocking, local)
}

pub fn create_pair(owner: usize, nonblocking: bool) -> Result<(usize, usize), i64> {
    let ip = config_ip();
    SOCKETS.lock().create_pair(owner, nonblocking, ip)
}

pub fn bind(id: usize, ip: [u8; 4], port: u16) -> Result<(), i64> {
    let config = config_ip();
    SOCKETS.lock().bind(id, ip, port, config)
}

/// Bind an IPv6 TCP socket; `UNSPECIFIED` selects the current address.
pub fn bind_v6(id: usize, ip: Ipv6, port: u16) -> Result<(), i64> {
    let local = {
        let table = SOCKETS.lock();
        let entry = table.get(id).ok_or(EBADF)?;
        if entry.core.family != Family::V6 {
            return Err(EINVAL);
        }
        let ours = super::ipv6_global().or_else(super::ipv6_link_local);
        if ipv6::is_unspecified(&ip) {
            if !ipv6::is_unspecified(&entry.core.local_ip6) {
                entry.core.local_ip6
            } else {
                ours.ok_or(EADDRNOTAVAIL)?
            }
        } else {
            let valid = Some(ip) == super::ipv6_global()
                || Some(ip) == super::ipv6_link_local();
            if !valid {
                return Err(EADDRNOTAVAIL);
            }
            ip
        }
    };
    SOCKETS.lock().bind_v6(id, local, port)
}

pub fn listen(id: usize, backlog: u32) -> Result<(), i64> {
    SOCKETS.lock().listen(id, backlog)
}

pub fn connect(id: usize, remote_ip: [u8; 4], remote_port: u16) -> Result<(), i64> {
    let kind = SOCKETS.lock().get(id).ok_or(EBADF)?.kind;
    match kind {
        SocketKind::Udp => {
            let config = config_ip();
            SOCKETS
                .lock()
                .connect_udp(id, remote_ip, remote_port, config)
        }
        SocketKind::Pair => Err(EOPNOTSUPP),
        SocketKind::Tcp => connect_tcp(id, remote_ip, remote_port),
    }
}

/// Active IPv6 open through the same `SocketCore` state machine.
pub fn connect_v6(id: usize, remote_ip: Ipv6, remote_port: u16) -> Result<(), i64> {
    if ipv6::is_unspecified(&remote_ip) || ipv6::is_multicast(&remote_ip) {
        return Err(EADDRNOTAVAIL);
    }
    let start = super::now_ms();
    let deadline = start.saturating_add(OPERATION_TIMEOUT_MS);
    let (nonblocking, syn) = {
        let mut table = SOCKETS.lock();
        let entry = table.get(id).ok_or(EBADF)?;
        if entry.kind != SocketKind::Tcp || entry.core.family != Family::V6 {
            return Err(EINVAL);
        }
        if entry.listener {
            return Err(EINVAL);
        }
        let nonblocking = entry.nonblocking;
        match entry.core.state {
            State::Established | State::CloseWait => return Err(EISCONN),
            State::SynSent => return Err(crate::linux_syscall::EALREADY),
            State::Closed => return Err(entry.core.error.unwrap_or(ECONNRESET)),
            State::Created | State::Bound => {
                let now = super::now_ms();
                table.begin_tcp_connect_v6(id, remote_ip, remote_port, now)?;
                let core = table.get(id).ok_or(EBADF)?.core;
                (nonblocking, Some(core))
            }
            _ => return Err(EINVAL),
        }
    };
    if let Some(core) = syn {
        let _ = send_core(&core, core.send_seq, 0, FLAG_SYN, &[]);
    }
    if nonblocking {
        let _ = super::poll();
        let table = SOCKETS.lock();
        let entry = table.get(id).ok_or(EBADF)?;
        return match entry.core.state {
            State::Established | State::CloseWait => Ok(()),
            State::Closed => Err(entry.core.error.unwrap_or(ECONNREFUSED)),
            State::SynSent => Err(EINPROGRESS),
            _ => Err(EINVAL),
        };
    }
    loop {
        super::poll();
        {
            let table = SOCKETS.lock();
            let entry = table.get(id).ok_or(EBADF)?;
            match entry.core.state {
                State::Established | State::CloseWait => return Ok(()),
                State::Closed => return Err(entry.core.error.unwrap_or(ECONNREFUSED)),
                State::SynSent => {}
                _ => return Err(EINVAL),
            }
        }
        if super::now_ms() >= deadline {
            let mut table = SOCKETS.lock();
            if let Some(entry) = table.get_mut(id) {
                if entry.core.state == State::SynSent {
                    entry.core.state = State::Closed;
                    entry.core.error = Some(ETIMEDOUT);
                    entry.pending_error = Some(ETIMEDOUT as i32);
                }
            }
            return Err(ETIMEDOUT);
        }
        crate::sched::sleep_ms(1);
    }
}

pub fn peer_v6(id: usize) -> Option<(Ipv6, u16)> {
    let table = SOCKETS.lock();
    let entry = table.get(id)?;
    if entry.core.family != Family::V6 {
        return None;
    }
    if entry.core.remote_port == 0 && ipv6::is_unspecified(&entry.core.remote_ip6) {
        return None;
    }
    Some((entry.core.remote_ip6, entry.core.remote_port))
}

fn connect_tcp(id: usize, remote_ip: [u8; 4], remote_port: u16) -> Result<(), i64> {
    if remote_ip == [0, 0, 0, 0] {
        return Err(EADDRNOTAVAIL);
    }
    let config = config_ip();
    let start = super::now_ms();
    let deadline = start.saturating_add(OPERATION_TIMEOUT_MS);
    let (nonblocking, syn) = {
        let mut table = SOCKETS.lock();
        let entry = table.get(id).ok_or(EBADF)?;
        if entry.listener {
            return Err(EINVAL);
        }
        let nonblocking = entry.nonblocking;
        match entry.core.state {
            State::Established | State::CloseWait => return Err(EISCONN),
            State::SynSent => return Err(crate::linux_syscall::EALREADY),
            State::Closed => return Err(entry.core.error.unwrap_or(ECONNRESET)),
            State::Created | State::Bound => {
                let now = super::now_ms();
                table.begin_tcp_connect(id, remote_ip, remote_port, config, now)?;
                let core = table.get(id).ok_or(EBADF)?.core;
                (nonblocking, Some(core))
            }
            _ => return Err(EINVAL),
        }
    };
    if let Some(core) = syn {
        let _ = send_core(&core, core.send_seq, 0, FLAG_SYN, &[]);
    }
    if nonblocking {
        let _ = super::poll();
        let table = SOCKETS.lock();
        let entry = table.get(id).ok_or(EBADF)?;
        return match entry.core.state {
            State::Established | State::CloseWait => Ok(()),
            State::Closed => Err(entry.core.error.unwrap_or(ECONNREFUSED)),
            State::SynSent => Err(EINPROGRESS),
            _ => Err(EINVAL),
        };
    }
    loop {
        super::poll();
        {
            let table = SOCKETS.lock();
            let entry = table.get(id).ok_or(EBADF)?;
            match entry.core.state {
                State::Established | State::CloseWait => return Ok(()),
                State::Closed => return Err(entry.core.error.unwrap_or(ECONNREFUSED)),
                State::SynSent => {}
                _ => return Err(EINVAL),
            }
        }
        if super::now_ms() >= deadline {
            let mut table = SOCKETS.lock();
            if let Some(entry) = table.get_mut(id) {
                if entry.core.state == State::SynSent {
                    entry.core.state = State::Closed;
                    entry.core.error = Some(ETIMEDOUT);
                    entry.pending_error = Some(ETIMEDOUT as i32);
                }
            }
            return Err(ETIMEDOUT);
        }
        crate::sched::sleep_ms(1);
    }
}

pub fn accept(id: usize) -> Result<(usize, Option<SockAddrIn>), i64> {
    loop {
        let (ready, nonblocking) = {
            let mut table = SOCKETS.lock();
            let nonblocking = table.get(id).ok_or(EBADF)?.nonblocking;
            let ready = table.accept_ready(id)?;
            (ready, nonblocking)
        };
        if let Some((child, peer)) = ready {
            return Ok((child, Some(peer)));
        }
        if nonblocking {
            return Err(EAGAIN);
        }
        super::poll();
        crate::sched::sleep_ms(1);
    }
}

pub fn send(
    id: usize,
    data: &[u8],
    destination: Option<SockAddrIn>,
) -> Result<usize, i64> {
    let kind = SOCKETS.lock().get(id).ok_or(EBADF)?.kind;
    if data.is_empty() {
        return Ok(0);
    }
    match kind {
        SocketKind::Tcp => send_tcp(id, data),
        SocketKind::Udp => send_udp(id, data, destination),
        SocketKind::Pair => send_pair(id, data),
    }
}

fn send_tcp(id: usize, data: &[u8]) -> Result<usize, i64> {
    let nonblocking = SOCKETS.lock().get(id).ok_or(EBADF)?.nonblocking;
    let deadline = super::now_ms().saturating_add(OPERATION_TIMEOUT_MS);
    let mut sent = 0usize;
    while sent < data.len() {
        let chunk_len = (data.len() - sent).min(tcp_core::MAX_PAYLOAD);
        loop {
            let info = SOCKETS.lock().tcp_send_info(id);
            let (core, sequence, acknowledgement) = match info {
                Ok(info) => info,
                Err(errno) => {
                    if sent > 0 {
                        return Ok(sent);
                    }
                    return Err(errno);
                }
            };
            if send_core(
                &core,
                sequence,
                acknowledgement,
                FLAG_PSH | FLAG_ACK,
                &data[sent..sent + chunk_len],
            ) {
                SOCKETS.lock().tcp_advance_send(id, chunk_len);
                break;
            }
            if sent > 0 {
                return Ok(sent);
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

fn send_udp(
    id: usize,
    data: &[u8],
    destination: Option<SockAddrIn>,
) -> Result<usize, i64> {
    let (local_port, connected_ip, connected_port, nonblocking, write_shutdown) = {
        let table = SOCKETS.lock();
        let entry = table.get(id).ok_or(EBADF)?;
        (
            entry.core.local_port,
            entry.core.remote_ip,
            entry.core.remote_port,
            entry.nonblocking,
            entry.write_shutdown,
        )
    };
    if write_shutdown {
        return Err(EPIPE);
    }
    let local_port = if local_port == 0 {
        let config = config_ip();
        SOCKETS.lock().ensure_udp_bound(id, config)?
    } else {
        local_port
    };
    let (remote_ip, remote_port) = match destination {
        Some(address) => {
            if address.address == [0, 0, 0, 0] {
                return Err(EDESTADDRREQ);
            }
            (address.address, address.port)
        }
        None => {
            if connected_port == 0 {
                return Err(EDESTADDRREQ);
            }
            (connected_ip, connected_port)
        }
    };
    if data.len() > super::ipv4::PAYLOAD_MAX - super::udp::HEADER_LEN {
        return Err(crate::linux_syscall::EMSGSIZE);
    }
    if nonblocking {
        match super::udp_try_send(remote_ip, remote_port, local_port, data) {
            super::UdpSend::Sent => Ok(data.len()),
            super::UdpSend::Pending => Err(EAGAIN),
            super::UdpSend::Failed => Err(EHOSTUNREACH),
        }
    } else if super::udp_send(remote_ip, remote_port, local_port, data) {
        Ok(data.len())
    } else {
        Err(EHOSTUNREACH)
    }
}

fn send_pair(id: usize, data: &[u8]) -> Result<usize, i64> {
    let nonblocking = SOCKETS.lock().get(id).ok_or(EBADF)?.nonblocking;
    let deadline = super::now_ms().saturating_add(OPERATION_TIMEOUT_MS);
    let mut sent = 0usize;
    while sent < data.len() {
        let outcome = SOCKETS.lock().pair_send_try(id, &data[sent..])?;
        match outcome {
            SendOutcome::Data(amount) => {
                sent += amount;
            }
            SendOutcome::WouldBlock => {
                if sent > 0 {
                    return Ok(sent);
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
    }
    Ok(sent)
}

pub fn recv(id: usize, out: &mut [u8]) -> Result<(usize, Option<SockAddrIn>), i64> {
    let (kind, local_port, nonblocking) = {
        let table = SOCKETS.lock();
        let entry = table.get(id).ok_or(EBADF)?;
        (entry.kind, entry.core.local_port, entry.nonblocking)
    };
    if kind == SocketKind::Udp && local_port == 0 {
        let config = config_ip();
        SOCKETS.lock().ensure_udp_bound(id, config)?;
    }
    loop {
        let outcome = SOCKETS.lock().try_recv(id, out)?;
        match outcome {
            ReadOutcome::Data { amount, source } => return Ok((amount, source)),
            ReadOutcome::Eof => return Ok((0, None)),
            ReadOutcome::WouldBlock => {
                if nonblocking {
                    return Err(EAGAIN);
                }
                super::poll();
                crate::sched::sleep_ms(1);
            }
        }
    }
}

pub fn shutdown(id: usize, how: i32) -> Result<(), i64> {
    let fin = SOCKETS.lock().shutdown(id, how)?;
    if let Some(core) = fin {
        send_fin(&core);
    }
    Ok(())
}

pub fn getsockname(id: usize) -> Result<SockAddrIn, i64> {
    SOCKETS.lock().getsockname(id)
}

pub fn getpeername(id: usize) -> Result<SockAddrIn, i64> {
    SOCKETS.lock().getpeername(id)
}

pub fn setsockopt(id: usize, level: i32, name: i32, value: i32) -> Result<(), i64> {
    SOCKETS.lock().set_option(id, level, name, value)
}

pub fn getsockopt(id: usize, level: i32, name: i32) -> Result<i32, i64> {
    SOCKETS.lock().get_option(id, level, name)
}

pub fn poll_events(id: usize, _events: i16) -> i16 {
    SOCKETS.lock().poll_events(id)
}

/// Dispatch one received TCP segment. Called from `net::poll` with the source
/// address and the IPv4 payload already trimmed to the TCP segment.
pub fn handle_segment(source: [u8; 4], payload: &[u8]) {
    let local = config_ip();
    let reply: Option<TcpReply> = {
        let mut table = SOCKETS.lock();
        table.handle_segment(source, local, payload)
    };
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

/// Dispatch one received IPv6 TCP segment. The checksum covers the IPv6 pseudo
/// header and only IPv6 sockets are candidates.
pub fn handle_segment_v6(source: Ipv6, destination: Ipv6, payload: &[u8]) {
    let reply: Option<TcpReply> = {
        let mut table = SOCKETS.lock();
        table.handle_segment_v6(source, destination, payload)
    };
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

/// Deliver one received UDP datagram to a matching bound socket.
pub fn handle_udp(
    source_ip: [u8; 4],
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> bool {
    SOCKETS
        .lock()
        .handle_udp(source_ip, source_port, destination_port, payload)
}

/// Retransmit one SYN whose timer has expired. Called from `net::poll`.
pub fn tick() {
    loop {
        let core = {
            let mut table = SOCKETS.lock();
            table.syn_retransmit_due(super::now_ms())
        };
        let Some(core) = core else {
            break;
        };
        let _ = send_core(&core, core.send_seq, 0, FLAG_SYN, &[]);
    }
}

/// Close socket `id`, send a best-effort FIN when connected and orphan any
/// listener children so no table entry leaks.
pub fn release(id: usize) {
    let closed = SOCKETS.lock().release(id);
    send_closed(closed);
}

pub fn release_owner(owner: usize) {
    let closed = SOCKETS.lock().release_owner(owner);
    send_closed(closed);
}
