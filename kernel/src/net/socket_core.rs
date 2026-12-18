//! Pure socket table for TCP, UDP and local socket pairs.
//!
//! This module has no hardware or scheduler dependency, so host tests can
//! exercise bind/listen/accept, UDP queues, options, shutdown and cleanup
//! directly. `net/socket.rs` wraps it with transmit, polling and blocking waits.

use alloc::vec::Vec;

use super::tcp_core::{
    self, Family, SocketCore, State, FLAG_ACK, FLAG_FIN, FLAG_SYN,
};
use crate::linux_syscall::{
    EADDRINUSE, EADDRNOTAVAIL, EALREADY, EBADF, ECONNRESET, EINVAL, EISCONN, EMFILE,
    ENOPROTOOPT, ENOTCONN, EOPNOTSUPP, EPIPE, IPPROTO_TCP, POLLERR, POLLHUP, POLLIN, POLLNVAL,
    POLLOUT, SHUT_RD, SHUT_RDWR, SHUT_WR, SO_BROADCAST, SO_ERROR, SO_KEEPALIVE, SO_RCVBUF,
    SO_REUSEADDR, SO_SNDBUF, SO_TYPE, SOL_SOCKET, SOCK_DGRAM, SOCK_STREAM, TCP_NODELAY, SockAddrIn,
};

pub const MAX_SOCKETS: usize = 32;
pub const RECV_BUFFER_MAX: usize = 64 * 1024;
pub const MAX_BACKLOG: usize = 16;
pub const UDP_QUEUE_MAX: usize = 16;
pub const UDP_PAYLOAD_MAX: usize = 1480 - 20 - 8;
const SYN_RETRY_MS: u64 = 500;
const EPHEMERAL_MIN: u16 = 49152;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SocketKind {
    Tcp,
    Udp,
    Pair,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReadOutcome {
    Data { amount: usize, source: Option<SockAddrIn> },
    WouldBlock,
    Eof,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SendOutcome {
    Data(usize),
    WouldBlock,
}

#[derive(Clone)]
pub struct UdpDatagram {
    pub source_ip: [u8; 4],
    pub source_port: u16,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy)]
pub struct TcpReply {
    pub core: SocketCore,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u8,
}

#[derive(Clone, Copy)]
pub struct ClosedSocket {
    pub core: SocketCore,
    pub send_fin: bool,
}

pub struct SocketEntry {
    pub owner: usize,
    pub kind: SocketKind,
    pub nonblocking: bool,
    pub core: SocketCore,
    pub listener: bool,
    pub backlog: usize,
    pub accept_queue: Vec<usize>,
    pub recv_buf: Vec<u8>,
    pub recv_queue: Vec<UdpDatagram>,
    pub peer_closed: bool,
    pub parent_listener: Option<usize>,
    pub last_syn_ms: u64,
    pub read_shutdown: bool,
    pub write_shutdown: bool,
    pub fin_sent: bool,
    pub pending_error: Option<i32>,
    pub reuseaddr: bool,
    pub broadcast: bool,
    pub keepalive: bool,
    pub nodelay: bool,
    pub sndbuf: i32,
    pub rcvbuf: i32,
    pub pair_peer: Option<usize>,
    pub peer_write_closed: bool,
}

impl SocketEntry {
    fn new(owner: usize, kind: SocketKind, nonblocking: bool, local_ip: [u8; 4]) -> Self {
        let mut core = SocketCore::new();
        core.local_ip = local_ip;
        Self {
            owner,
            kind,
            nonblocking,
            core,
            listener: false,
            backlog: 1,
            accept_queue: Vec::new(),
            recv_buf: Vec::new(),
            recv_queue: Vec::new(),
            peer_closed: false,
            parent_listener: None,
            last_syn_ms: 0,
            read_shutdown: false,
            write_shutdown: false,
            fin_sent: false,
            pending_error: None,
            reuseaddr: false,
            broadcast: false,
            keepalive: false,
            nodelay: false,
            sndbuf: 32 * 1024,
            rcvbuf: 32 * 1024,
            pair_peer: None,
            peer_write_closed: false,
        }
    }

    fn new_v6(owner: usize, nonblocking: bool, local_ip6: [u8; 16]) -> Self {
        let mut entry = Self::new(owner, SocketKind::Tcp, nonblocking, [0; 4]);
        entry.core = SocketCore::new_v6();
        entry.core.local_ip6 = local_ip6;
        entry
    }
}

pub struct SocketTable {
    pub slots: [Option<SocketEntry>; MAX_SOCKETS],
    next_port: u16,
    next_isn: u32,
}

impl SocketTable {
    pub const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_SOCKETS],
            next_port: EPHEMERAL_MIN,
            next_isn: 1,
        }
    }

    pub fn get(&self, id: usize) -> Option<&SocketEntry> {
        self.slots.get(id).and_then(|slot| slot.as_ref())
    }

    pub fn get_mut(&mut self, id: usize) -> Option<&mut SocketEntry> {
        self.slots.get_mut(id).and_then(|slot| slot.as_mut())
    }

    fn free_slot(&self) -> Option<usize> {
        self.slots.iter().position(|slot| slot.is_none())
    }

    fn bump_port(&mut self) -> u16 {
        let port = if self.next_port < EPHEMERAL_MIN {
            EPHEMERAL_MIN
        } else {
            self.next_port
        };
        self.next_port = if port >= u16::MAX {
            EPHEMERAL_MIN
        } else {
            port + 1
        };
        port
    }

    fn port_in_use(&self, kind: SocketKind, port: u16, family: Family) -> bool {
        self.slots.iter().any(|slot| {
            slot.as_ref()
                .map(|entry| {
                    entry.kind == kind
                        && entry.core.family == family
                        && entry.core.local_port == port
                        && entry.core.state != State::Created
                })
                .unwrap_or(false)
        })
    }

    pub fn alloc_ephemeral_port(&mut self, kind: SocketKind, family: Family) -> Option<u16> {
        for _ in 0..4096 {
            let port = self.bump_port();
            if !self.port_in_use(kind, port, family) {
                return Some(port);
            }
        }
        None
    }

    fn next_isn(&mut self, port: u16) -> u32 {
        let salt = self.next_isn;
        self.next_isn = self.next_isn.wrapping_add(1);
        ((port as u32) << 16)
            .wrapping_add(salt.wrapping_mul(2654435761))
            ^ salt
    }

    pub fn create(
        &mut self,
        owner: usize,
        kind: SocketKind,
        nonblocking: bool,
        local_ip: [u8; 4],
    ) -> Result<usize, i64> {
        let slot = self.free_slot().ok_or(EMFILE)?;
        self.slots[slot] = Some(SocketEntry::new(owner, kind, nonblocking, local_ip));
        Ok(slot)
    }

    /// Create an IPv6 TCP socket with the link-local or global address.
    pub fn create_v6(
        &mut self,
        owner: usize,
        nonblocking: bool,
        local_ip6: [u8; 16],
    ) -> Result<usize, i64> {
        let slot = self.free_slot().ok_or(EMFILE)?;
        self.slots[slot] = Some(SocketEntry::new_v6(owner, nonblocking, local_ip6));
        Ok(slot)
    }

    pub fn create_pair(
        &mut self,
        owner: usize,
        nonblocking: bool,
        local_ip: [u8; 4],
    ) -> Result<(usize, usize), i64> {
        let first = self.free_slot().ok_or(EMFILE)?;
        self.slots[first] = Some(SocketEntry::new(owner, SocketKind::Pair, nonblocking, local_ip));
        let second = match self.free_slot() {
            Some(slot) => slot,
            None => {
                self.slots[first] = None;
                return Err(EMFILE);
            }
        };
        self.slots[second] =
            Some(SocketEntry::new(owner, SocketKind::Pair, nonblocking, local_ip));
        if let Some(entry) = self.slots[first].as_mut() {
            entry.pair_peer = Some(second);
            entry.core.state = State::Established;
        }
        if let Some(entry) = self.slots[second].as_mut() {
            entry.pair_peer = Some(first);
            entry.core.state = State::Established;
        }
        Ok((first, second))
    }

    pub fn bind(
        &mut self,
        id: usize,
        ip: [u8; 4],
        port: u16,
        config_ip: [u8; 4],
    ) -> Result<(), i64> {
        let (kind, state, local_port, family) = {
            let entry = self.get(id).ok_or(EBADF)?;
            if entry.kind == SocketKind::Pair {
                return Err(EOPNOTSUPP);
            }
            if entry.core.family != Family::V4 {
                return Err(EINVAL);
            }
            (entry.kind, entry.core.state, entry.core.local_port, entry.core.family)
        };
        let bound_ip = if ip == [0, 0, 0, 0] { config_ip } else { ip };
        if bound_ip != config_ip {
            return Err(EADDRNOTAVAIL);
        }
        if state != State::Created || local_port != 0 {
            return Err(EINVAL);
        }
        let chosen = if port == 0 {
            self.alloc_ephemeral_port(kind, family).ok_or(EADDRINUSE)?
        } else {
            if self.port_in_use(kind, port, family) {
                return Err(EADDRINUSE);
            }
            port
        };
        let entry = self.get_mut(id).ok_or(EBADF)?;
        entry.core.bind(bound_ip, chosen)
    }

    /// Bind an IPv6 TCP socket to one of our addresses.
    pub fn bind_v6(&mut self, id: usize, ip: [u8; 16], port: u16) -> Result<(), i64> {
        let (kind, state, local_port) = {
            let entry = self.get(id).ok_or(EBADF)?;
            if entry.kind != SocketKind::Tcp || entry.core.family != Family::V6 {
                return Err(EINVAL);
            }
            (entry.kind, entry.core.state, entry.core.local_port)
        };
        if state != State::Created || local_port != 0 {
            return Err(EINVAL);
        }
        let chosen = if port == 0 {
            self.alloc_ephemeral_port(kind, Family::V6).ok_or(EADDRINUSE)?
        } else {
            if self.port_in_use(kind, port, Family::V6) {
                return Err(EADDRINUSE);
            }
            port
        };
        let entry = self.get_mut(id).ok_or(EBADF)?;
        entry.core.bind_v6(ip, chosen)
    }

    pub fn listen(&mut self, id: usize, backlog: u32) -> Result<(), i64> {
        let (kind, state, local_port, local_ip, local_ip6, family) = {
            let entry = self.get(id).ok_or(EBADF)?;
            if entry.kind != SocketKind::Tcp {
                return Err(EOPNOTSUPP);
            }
            if !entry.listener
                && entry.core.state != State::Created
                && entry.core.state != State::Bound
            {
                return Err(EINVAL);
            }
            (
                entry.kind,
                entry.core.state,
                entry.core.local_port,
                entry.core.local_ip,
                entry.core.local_ip6,
                entry.core.family,
            )
        };
        if self.get(id).map(|entry| entry.listener).unwrap_or(false) {
            if state != State::Listening {
                return Err(EINVAL);
            }
            let entry = self.get_mut(id).ok_or(EBADF)?;
            entry.backlog = (backlog as usize).clamp(1, MAX_BACKLOG);
            return Ok(());
        }
        let chosen = if local_port == 0 {
            self.alloc_ephemeral_port(kind, family).ok_or(EADDRINUSE)?
        } else {
            local_port
        };
        let entry = self.get_mut(id).ok_or(EBADF)?;
        match family {
            Family::V4 => entry.core.set_local_port(local_ip, chosen),
            Family::V6 => entry.core.set_local_port_v6(local_ip6, chosen),
        }
        entry.core.listen()?;
        entry.listener = true;
        entry.backlog = (backlog as usize).clamp(1, MAX_BACKLOG);
        Ok(())
    }

    /// Start an active TCP open. Returns the initial sequence number to send.
    pub fn begin_tcp_connect(
        &mut self,
        id: usize,
        remote_ip: [u8; 4],
        remote_port: u16,
        config_ip: [u8; 4],
        now_ms: u64,
    ) -> Result<u32, i64> {
        let (kind, state, local_port) = {
            let entry = self.get(id).ok_or(EBADF)?;
            if entry.kind != SocketKind::Tcp {
                return Err(EOPNOTSUPP);
            }
            if entry.core.family != Family::V4 {
                return Err(EINVAL);
            }
            if entry.listener {
                return Err(EINVAL);
            }
            (entry.kind, entry.core.state, entry.core.local_port)
        };
        match state {
            State::Created | State::Bound => {}
            State::SynSent => return Err(EALREADY),
            State::Established | State::Closed => return Err(EISCONN),
            _ => return Err(EINVAL),
        }
        let chosen = if local_port == 0 {
            self.alloc_ephemeral_port(kind, Family::V4).ok_or(EADDRINUSE)?
        } else {
            local_port
        };
        let isn = self.next_isn(chosen);
        let entry = self.get_mut(id).ok_or(EBADF)?;
        if entry.core.local_ip == [0, 0, 0, 0] {
            entry.core.local_ip = config_ip;
        }
        entry.core.set_local_port(entry.core.local_ip, chosen);
        entry.core.connect(remote_ip, remote_port, isn)?;
        entry.last_syn_ms = now_ms;
        Ok(isn)
    }

    /// Start an active IPv6 TCP open. Returns the initial sequence number.
    pub fn begin_tcp_connect_v6(
        &mut self,
        id: usize,
        remote_ip: [u8; 16],
        remote_port: u16,
        now_ms: u64,
    ) -> Result<u32, i64> {
        let (kind, state, local_port) = {
            let entry = self.get(id).ok_or(EBADF)?;
            if entry.kind != SocketKind::Tcp {
                return Err(EOPNOTSUPP);
            }
            if entry.core.family != Family::V6 {
                return Err(EINVAL);
            }
            if entry.listener {
                return Err(EINVAL);
            }
            (entry.kind, entry.core.state, entry.core.local_port)
        };
        match state {
            State::Created | State::Bound => {}
            State::SynSent => return Err(EALREADY),
            State::Established | State::CloseWait => return Err(EISCONN),
            State::Closed => {
                let error = self.get(id).ok_or(EBADF)?.core.error;
                return Err(error.unwrap_or(ECONNRESET));
            }
            _ => return Err(EINVAL),
        }
        let chosen = if local_port == 0 {
            self.alloc_ephemeral_port(kind, Family::V6).ok_or(EADDRINUSE)?
        } else {
            local_port
        };
        let isn = self.next_isn(chosen);
        let entry = self.get_mut(id).ok_or(EBADF)?;
        let local = entry.core.local_ip6;
        if local == [0; 16] {
            return Err(EADDRNOTAVAIL);
        }
        entry.core.set_local_port_v6(local, chosen);
        entry.core.connect_v6(remote_ip, remote_port, isn)?;
        entry.last_syn_ms = now_ms;
        Ok(isn)
    }

    pub fn ensure_udp_bound(&mut self, id: usize, config_ip: [u8; 4]) -> Result<u16, i64> {
        let (kind, state, local_port, local_ip) = {
            let entry = self.get(id).ok_or(EBADF)?;
            if entry.kind != SocketKind::Udp {
                return Err(EOPNOTSUPP);
            }
            (entry.kind, entry.core.state, entry.core.local_port, entry.core.local_ip)
        };
        if local_port != 0 {
            return Ok(local_port);
        }
        if !matches!(state, State::Created | State::Bound) {
            return Err(EINVAL);
        }
        let family = self.get(id).ok_or(EBADF)?.core.family;
        let chosen = self.alloc_ephemeral_port(kind, family).ok_or(EADDRINUSE)?;
        let entry = self.get_mut(id).ok_or(EBADF)?;
        entry.core.local_ip = if local_ip == [0, 0, 0, 0] {
            config_ip
        } else {
            local_ip
        };
        entry.core.local_port = chosen;
        entry.core.state = State::Bound;
        Ok(chosen)
    }

    pub fn connect_udp(
        &mut self,
        id: usize,
        remote_ip: [u8; 4],
        remote_port: u16,
        config_ip: [u8; 4],
    ) -> Result<(), i64> {
        let kind = self.get(id).ok_or(EBADF)?.kind;
        if kind != SocketKind::Udp {
            return Err(EOPNOTSUPP);
        }
        let _ = self.ensure_udp_bound(id, config_ip)?;
        let entry = self.get_mut(id).ok_or(EBADF)?;
        entry.core.remote_ip = remote_ip;
        entry.core.remote_port = remote_port;
        Ok(())
    }

    pub fn accept_ready(&mut self, id: usize) -> Result<Option<(usize, SockAddrIn)>, i64> {
        {
            let entry = self.get(id).ok_or(EBADF)?;
            if entry.kind != SocketKind::Tcp {
                return Err(EOPNOTSUPP);
            }
            if !entry.listener || entry.core.state != State::Listening {
                return Err(EINVAL);
            }
        }
        loop {
            let child = {
                let listener = self.get_mut(id).ok_or(EBADF)?;
                if listener.accept_queue.is_empty() {
                    return Ok(None);
                }
                listener.accept_queue.remove(0)
            };
            if let Some(entry) = self.get_mut(child) {
                entry.parent_listener = None;
                let peer = SockAddrIn {
                    port: entry.core.remote_port,
                    address: entry.core.remote_ip,
                };
                return Ok(Some((child, peer)));
            }
        }
    }

    pub fn syn_retransmit_due(&mut self, now_ms: u64) -> Option<SocketCore> {
        for slot in self.slots.iter_mut() {
            if let Some(entry) = slot.as_mut() {
                if entry.kind == SocketKind::Tcp
                    && entry.core.state == State::SynSent
                    && now_ms.saturating_sub(entry.last_syn_ms) >= SYN_RETRY_MS
                {
                    entry.last_syn_ms = now_ms;
                    return Some(entry.core);
                }
            }
        }
        None
    }

    pub fn tcp_send_info(&self, id: usize) -> Result<(SocketCore, u32, u32), i64> {
        let entry = self.get(id).ok_or(EBADF)?;
        if entry.kind != SocketKind::Tcp {
            return Err(EOPNOTSUPP);
        }
        if entry.write_shutdown || entry.fin_sent {
            return Err(EPIPE);
        }
        if entry.listener {
            return Err(ENOTCONN);
        }
        match entry.core.state {
            State::Established | State::CloseWait => {
                Ok((entry.core, entry.core.send_seq, entry.core.recv_seq))
            }
            State::Closed => Err(entry.core.error.unwrap_or(ECONNRESET)),
            State::SynSent | State::SynReceived => Err(ENOTCONN),
            State::Created | State::Bound | State::Listening => Err(ENOTCONN),
        }
    }

    pub fn tcp_advance_send(&mut self, id: usize, amount: usize) -> bool {
        if let Some(entry) = self.get_mut(id) {
            if entry.kind == SocketKind::Tcp {
                entry.core.send_seq = entry.core.send_seq.wrapping_add(amount as u32);
                return true;
            }
        }
        false
    }

    /// Buffer one received IPv4 TCP segment and queue passive opens for accept.
    pub fn handle_segment(
        &mut self,
        source_ip: [u8; 4],
        local_ip: [u8; 4],
        payload: &[u8],
    ) -> Option<TcpReply> {
        if !tcp_core::verify_checksum(source_ip, local_ip, payload) {
            return None;
        }
        let segment = tcp_core::parse_segment(payload)?;
        self.dispatch_segment(Family::V4, source_ip, [0; 16], local_ip, [0; 16], &segment)
    }

    /// Buffer one received IPv6 TCP segment.
    pub fn handle_segment_v6(
        &mut self,
        source_ip: [u8; 16],
        local_ip: [u8; 16],
        payload: &[u8],
    ) -> Option<TcpReply> {
        if !tcp_core::verify_checksum_v6(source_ip, local_ip, payload) {
            return None;
        }
        let segment = tcp_core::parse_segment(payload)?;
        self.dispatch_segment(Family::V6, [0; 4], source_ip, [0; 4], local_ip, &segment)
    }

    fn dispatch_segment(
        &mut self,
        family: Family,
        source_ip: [u8; 4],
        source_v6: [u8; 16],
        local_ip: [u8; 4],
        local_v6: [u8; 16],
        segment: &tcp_core::Segment<'_>,
    ) -> Option<TcpReply> {
        let mut connection = None;
        for (index, slot) in self.slots.iter().enumerate() {
            if let Some(entry) = slot.as_ref() {
                let address_matches = match family {
                    Family::V4 => {
                        entry.core.local_ip == local_ip && entry.core.remote_ip == source_ip
                    }
                    Family::V6 => {
                        entry.core.local_ip6 == local_v6 && entry.core.remote_ip6 == source_v6
                    }
                };
                if entry.kind == SocketKind::Tcp
                    && entry.core.family == family
                    && !entry.listener
                    && address_matches
                    && entry.core.local_port == segment.destination_port
                    && entry.core.remote_port == segment.source_port
                    && !matches!(
                        entry.core.state,
                        State::Created | State::Bound | State::Listening
                    )
                {
                    connection = Some(index);
                    break;
                }
            }
        }
        if let Some(index) = connection {
            let mut reply = None;
            let mut queue_child = false;
            {
                let entry = self.slots[index].as_mut()?;
                let state = entry.core.state;
                if segment.flags & tcp_core::FLAG_RST != 0 {
                    entry.core.on_rst();
                    entry.peer_closed = true;
                    entry.pending_error = entry.core.error.map(|code| code as i32);
                } else if state == State::SynSent {
                    if segment.flags & (FLAG_SYN | FLAG_ACK) == (FLAG_SYN | FLAG_ACK)
                        && entry.core.on_synack(
                            segment.sequence,
                            segment.acknowledgement,
                            segment.window,
                        )
                    {
                        reply = Some(TcpReply {
                            core: entry.core,
                            sequence: entry.core.send_seq,
                            acknowledgement: entry.core.recv_seq,
                            flags: FLAG_ACK,
                        });
                    }
                } else if state == State::SynReceived {
                    if segment.flags & FLAG_SYN != 0 && segment.flags & FLAG_ACK == 0 {
                        reply = Some(TcpReply {
                            core: entry.core,
                            sequence: entry.core.send_seq,
                            acknowledgement: entry.core.recv_seq,
                            flags: FLAG_SYN | FLAG_ACK,
                        });
                    } else if segment.flags & FLAG_ACK != 0
                        && entry.core.on_ack(segment.acknowledgement)
                    {
                        let mut ack_needed = false;
                        if !segment.payload.is_empty() {
                            if entry.core.on_data(segment.sequence, segment.payload.len()) {
                                append_recv(&mut entry.recv_buf, segment.payload);
                            }
                            ack_needed = true;
                        }
                        queue_child = entry.parent_listener.is_some();
                        if ack_needed {
                            reply = Some(TcpReply {
                                core: entry.core,
                                sequence: entry.core.send_seq,
                                acknowledgement: entry.core.recv_seq,
                                flags: FLAG_ACK,
                            });
                        }
                    }
                } else if matches!(state, State::Established | State::CloseWait) {
                    let mut ack_needed = false;
                    if !segment.payload.is_empty() {
                        if entry.core.on_data(segment.sequence, segment.payload.len()) {
                            append_recv(&mut entry.recv_buf, segment.payload);
                        }
                        ack_needed = true;
                    }
                    if segment.flags & FLAG_FIN != 0 {
                        let fin_sequence = segment.sequence.wrapping_add(segment.payload.len() as u32);
                        if entry.core.on_fin(fin_sequence) {
                            entry.peer_closed = true;
                            ack_needed = true;
                        }
                    }
                    if ack_needed {
                        reply = Some(TcpReply {
                            core: entry.core,
                            sequence: entry.core.send_seq,
                            acknowledgement: entry.core.recv_seq,
                            flags: FLAG_ACK,
                        });
                    }
                }
            }
            if queue_child {
                let parent = self.slots[index].as_ref().and_then(|entry| entry.parent_listener);
                let mut accepted = false;
                if let Some(parent) = parent {
                    if let Some(listener) = self.slots[parent].as_mut() {
                        if listener.listener
                            && listener.core.state == State::Listening
                            && listener.accept_queue.len() < listener.backlog.max(1)
                        {
                            listener.accept_queue.push(index);
                            accepted = true;
                        }
                    }
                }
                if !accepted {
                    self.slots[index] = None;
                }
            }
            return reply;
        }

        if segment.flags & FLAG_SYN != 0 && segment.flags & FLAG_ACK == 0 {
            let listener_index = self.slots.iter().position(|slot| {
                slot.as_ref()
                    .map(|entry| {
                        let address_matches = match family {
                            Family::V4 => entry.core.local_ip == local_ip,
                            Family::V6 => entry.core.local_ip6 == local_v6,
                        };
                        entry.kind == SocketKind::Tcp
                            && entry.core.family == family
                            && entry.listener
                            && entry.core.state == State::Listening
                            && address_matches
                            && entry.core.local_port == segment.destination_port
                    })
                    .unwrap_or(false)
            })?;
            let slot_index = self.free_slot()?;
            let (owner, listener_ip, listener_ip6, local_port) = {
                let listener = self.slots[listener_index].as_ref()?;
                (
                    listener.owner,
                    listener.core.local_ip,
                    listener.core.local_ip6,
                    listener.core.local_port,
                )
            };
            let isn = self.next_isn(local_port);
            let child = match family {
                Family::V4 => SocketCore::child_for_syn(
                    listener_ip,
                    local_port,
                    source_ip,
                    segment.source_port,
                    segment.sequence,
                    isn,
                ),
                Family::V6 => SocketCore::child_for_syn_v6(
                    listener_ip6,
                    local_port,
                    source_v6,
                    segment.source_port,
                    segment.sequence,
                    isn,
                ),
            };
            let mut entry = SocketEntry::new(owner, SocketKind::Tcp, false, listener_ip);
            entry.core = child;
            entry.parent_listener = Some(listener_index);
            self.slots[slot_index] = Some(entry);
            return Some(TcpReply {
                core: child,
                sequence: child.send_seq,
                acknowledgement: child.recv_seq,
                flags: FLAG_SYN | FLAG_ACK,
            });
        }
        None
    }

    pub fn handle_udp(
        &mut self,
        source_ip: [u8; 4],
        source_port: u16,
        destination_port: u16,
        payload: &[u8],
    ) -> bool {
        let index = self.slots.iter().position(|slot| {
            slot.as_ref()
                .map(|entry| {
                    entry.kind == SocketKind::Udp
                        && entry.core.local_port == destination_port
                        && entry.core.state != State::Created
                        && !entry.read_shutdown
                        && (entry.core.remote_port == 0
                            || (entry.core.remote_ip == source_ip
                                && entry.core.remote_port == source_port))
                })
                .unwrap_or(false)
        });
        let Some(index) = index else {
            return false;
        };
        let Some(entry) = self.slots[index].as_mut() else {
            return false;
        };
        if entry.recv_queue.len() >= UDP_QUEUE_MAX {
            return false;
        }
        entry.recv_queue.push(UdpDatagram {
            source_ip,
            source_port,
            data: payload.to_vec(),
        });
        true
    }

    pub fn try_recv(&mut self, id: usize, out: &mut [u8]) -> Result<ReadOutcome, i64> {
        let entry = self.get_mut(id).ok_or(EBADF)?;
        match entry.kind {
            SocketKind::Udp => {
                if entry.read_shutdown {
                    return Ok(ReadOutcome::Eof);
                }
                if entry.recv_queue.is_empty() {
                    return Ok(ReadOutcome::WouldBlock);
                }
                let datagram = entry.recv_queue.remove(0);
                let amount = out.len().min(datagram.data.len());
                out[..amount].copy_from_slice(&datagram.data[..amount]);
                Ok(ReadOutcome::Data {
                    amount,
                    source: Some(SockAddrIn {
                        port: datagram.source_port,
                        address: datagram.source_ip,
                    }),
                })
            }
            SocketKind::Tcp => {
                if !entry.recv_buf.is_empty() {
                    let amount = out.len().min(entry.recv_buf.len());
                    out[..amount].copy_from_slice(&entry.recv_buf[..amount]);
                    entry.recv_buf.drain(..amount);
                    let source = if entry.core.remote_port != 0 {
                        Some(SockAddrIn {
                            port: entry.core.remote_port,
                            address: entry.core.remote_ip,
                        })
                    } else {
                        None
                    };
                    return Ok(ReadOutcome::Data { amount, source });
                }
                if let Some(code) = entry.pending_error.take() {
                    return Err(code as i64);
                }
                if entry.peer_closed
                    || entry.read_shutdown
                    || entry.core.state == State::CloseWait
                {
                    return Ok(ReadOutcome::Eof);
                }
                match entry.core.state {
                    State::Closed => {
                        if let Some(error) = entry.core.error {
                            Err(error)
                        } else {
                            Ok(ReadOutcome::Eof)
                        }
                    }
                    State::Created | State::Bound | State::Listening => Err(ENOTCONN),
                    State::SynSent | State::SynReceived | State::Established => {
                        Ok(ReadOutcome::WouldBlock)
                    }
                    State::CloseWait => Ok(ReadOutcome::Eof),
                }
            }
            SocketKind::Pair => {
                if !entry.recv_buf.is_empty() {
                    let amount = out.len().min(entry.recv_buf.len());
                    out[..amount].copy_from_slice(&entry.recv_buf[..amount]);
                    entry.recv_buf.drain(..amount);
                    return Ok(ReadOutcome::Data {
                        amount,
                        source: None,
                    });
                }
                if entry.read_shutdown || entry.peer_write_closed || entry.peer_closed {
                    Ok(ReadOutcome::Eof)
                } else {
                    Ok(ReadOutcome::WouldBlock)
                }
            }
        }
    }

    pub fn pair_send_try(&mut self, id: usize, data: &[u8]) -> Result<SendOutcome, i64> {
        let (peer, write_shutdown) = {
            let entry = self.get(id).ok_or(EBADF)?;
            if entry.kind != SocketKind::Pair {
                return Err(EOPNOTSUPP);
            }
            (entry.pair_peer, entry.write_shutdown)
        };
        if write_shutdown {
            return Err(EPIPE);
        }
        let Some(peer) = peer else {
            return Err(EPIPE);
        };
        let Some(target) = self.slots.get(peer).and_then(|slot| slot.as_ref()) else {
            return Err(EPIPE);
        };
        if target.kind != SocketKind::Pair || target.read_shutdown {
            return Err(EPIPE);
        }
        if target.recv_buf.len() >= RECV_BUFFER_MAX {
            return Ok(SendOutcome::WouldBlock);
        }
        let room = RECV_BUFFER_MAX - target.recv_buf.len();
        let amount = data.len().min(room);
        if amount == 0 {
            return Ok(SendOutcome::WouldBlock);
        }
        let target = self.slots[peer].as_mut().ok_or(EPIPE)?;
        target.recv_buf.extend_from_slice(&data[..amount]);
        Ok(SendOutcome::Data(amount))
    }

    pub fn shutdown(&mut self, id: usize, how: i32) -> Result<Option<SocketCore>, i64> {
        if how != SHUT_RD && how != SHUT_WR && how != SHUT_RDWR {
            return Err(EINVAL);
        }
        let (kind, remote_port, pair_peer) = {
            let entry = self.get(id).ok_or(EBADF)?;
            (entry.kind, entry.core.remote_port, entry.pair_peer)
        };
        let read = how == SHUT_RD || how == SHUT_RDWR;
        let write = how == SHUT_WR || how == SHUT_RDWR;
        match kind {
            SocketKind::Tcp => {
                let state = {
                    let entry = self.get(id).ok_or(EBADF)?;
                    entry.core.state
                };
                if !matches!(state, State::Established | State::CloseWait) {
                    return Err(ENOTCONN);
                }
                let entry = self.get_mut(id).ok_or(EBADF)?;
                if read {
                    entry.read_shutdown = true;
                }
                if write {
                    entry.write_shutdown = true;
                }
                if write && !entry.fin_sent {
                    entry.fin_sent = true;
                    return Ok(Some(entry.core));
                }
                Ok(None)
            }
            SocketKind::Udp => {
                if remote_port == 0 {
                    return Err(ENOTCONN);
                }
                let entry = self.get_mut(id).ok_or(EBADF)?;
                if read {
                    entry.read_shutdown = true;
                }
                if write {
                    entry.write_shutdown = true;
                }
                Ok(None)
            }
            SocketKind::Pair => {
                let entry = self.get_mut(id).ok_or(EBADF)?;
                if read {
                    entry.read_shutdown = true;
                }
                if write {
                    entry.write_shutdown = true;
                }
                if write {
                    if let Some(peer) = pair_peer {
                        if let Some(target) = self.slots.get_mut(peer).and_then(|s| s.as_mut()) {
                            target.peer_write_closed = true;
                        }
                    }
                }
                Ok(None)
            }
        }
    }

    pub fn getsockname(&self, id: usize) -> Result<SockAddrIn, i64> {
        let entry = self.get(id).ok_or(EBADF)?;
        if entry.kind == SocketKind::Pair {
            return Err(EOPNOTSUPP);
        }
        if entry.core.local_port == 0 {
            return Ok(SockAddrIn {
                port: 0,
                address: [0, 0, 0, 0],
            });
        }
        Ok(SockAddrIn {
            port: entry.core.local_port,
            address: entry.core.local_ip,
        })
    }

    pub fn getpeername(&self, id: usize) -> Result<SockAddrIn, i64> {
        let entry = self.get(id).ok_or(EBADF)?;
        match entry.kind {
            SocketKind::Pair => Err(EOPNOTSUPP),
            SocketKind::Udp => {
                if entry.core.remote_port == 0 {
                    Err(ENOTCONN)
                } else {
                    Ok(SockAddrIn {
                        port: entry.core.remote_port,
                        address: entry.core.remote_ip,
                    })
                }
            }
            SocketKind::Tcp => {
                if !matches!(entry.core.state, State::Established | State::CloseWait)
                    || entry.core.remote_port == 0
                {
                    Err(ENOTCONN)
                } else {
                    Ok(SockAddrIn {
                        port: entry.core.remote_port,
                        address: entry.core.remote_ip,
                    })
                }
            }
        }
    }

    pub fn set_option(
        &mut self,
        id: usize,
        level: i32,
        name: i32,
        value: i32,
    ) -> Result<(), i64> {
        let kind = self.get(id).ok_or(EBADF)?.kind;
        let entry = self.get_mut(id).ok_or(EBADF)?;
        if level == SOL_SOCKET {
            match name {
                SO_REUSEADDR => entry.reuseaddr = value != 0,
                SO_BROADCAST => entry.broadcast = value != 0,
                SO_KEEPALIVE => entry.keepalive = value != 0,
                SO_SNDBUF => {
                    if value <= 0 {
                        return Err(EINVAL);
                    }
                    entry.sndbuf = value;
                }
                SO_RCVBUF => {
                    if value <= 0 {
                        return Err(EINVAL);
                    }
                    entry.rcvbuf = value;
                }
                SO_ERROR | SO_TYPE => return Err(ENOPROTOOPT),
                _ => return Err(ENOPROTOOPT),
            }
            Ok(())
        } else if level == IPPROTO_TCP as i32 {
            if kind != SocketKind::Tcp {
                return Err(ENOPROTOOPT);
            }
            if name == TCP_NODELAY {
                entry.nodelay = value != 0;
                Ok(())
            } else {
                Err(ENOPROTOOPT)
            }
        } else {
            Err(ENOPROTOOPT)
        }
    }

    pub fn get_option(&mut self, id: usize, level: i32, name: i32) -> Result<i32, i64> {
        let entry = self.get_mut(id).ok_or(EBADF)?;
        if level == SOL_SOCKET {
            let value = match name {
                SO_REUSEADDR => entry.reuseaddr as i32,
                SO_BROADCAST => entry.broadcast as i32,
                SO_KEEPALIVE => entry.keepalive as i32,
                SO_SNDBUF => entry.sndbuf,
                SO_RCVBUF => entry.rcvbuf,
                SO_ERROR => entry.pending_error.take().unwrap_or(0),
                SO_TYPE => match entry.kind {
                    SocketKind::Udp => SOCK_DGRAM as i32,
                    SocketKind::Tcp | SocketKind::Pair => SOCK_STREAM as i32,
                },
                _ => return Err(ENOPROTOOPT),
            };
            Ok(value)
        } else if level == IPPROTO_TCP as i32 {
            if entry.kind != SocketKind::Tcp || name != TCP_NODELAY {
                return Err(ENOPROTOOPT);
            }
            Ok(entry.nodelay as i32)
        } else {
            Err(ENOPROTOOPT)
        }
    }

    pub fn poll_events(&self, id: usize) -> i16 {
        let Some(entry) = self.slots.get(id).and_then(|slot| slot.as_ref()) else {
            return POLLNVAL;
        };
        let mut revents = 0i16;
        match entry.kind {
            SocketKind::Tcp => {
                if entry.listener {
                    if entry.core.state == State::Listening && !entry.accept_queue.is_empty() {
                        revents |= POLLIN;
                    }
                } else {
                    match entry.core.state {
                        State::Closed => {
                            revents |= POLLIN | POLLOUT | POLLHUP;
                            if entry.pending_error.is_some() || entry.core.error.is_some() {
                                revents |= POLLERR;
                            }
                        }
                        State::Established | State::CloseWait => {
                            if !entry.recv_buf.is_empty()
                                || entry.peer_closed
                                || entry.read_shutdown
                                || entry.core.state == State::CloseWait
                            {
                                revents |= POLLIN;
                            }
                            if !entry.write_shutdown && !entry.fin_sent {
                                revents |= POLLOUT;
                            }
                        }
                        _ => {}
                    }
                }
            }
            SocketKind::Udp => {
                if !entry.recv_queue.is_empty() || entry.read_shutdown {
                    revents |= POLLIN;
                }
                if !entry.write_shutdown {
                    revents |= POLLOUT;
                }
            }
            SocketKind::Pair => {
                if !entry.recv_buf.is_empty()
                    || entry.read_shutdown
                    || entry.peer_write_closed
                    || entry.peer_closed
                {
                    revents |= POLLIN;
                }
                let peer_ready = entry
                    .pair_peer
                    .and_then(|peer| self.slots.get(peer).and_then(|slot| slot.as_ref()))
                    .map(|peer| {
                        peer.kind == SocketKind::Pair
                            && !peer.read_shutdown
                            && peer.recv_buf.len() < RECV_BUFFER_MAX
                    })
                    .unwrap_or(false);
                if !entry.write_shutdown && peer_ready {
                    revents |= POLLOUT;
                }
            }
        }
        revents
    }

    pub fn release(&mut self, id: usize) -> Vec<ClosedSocket> {
        let Some(mut entry) = self.slots.get_mut(id).and_then(|slot| slot.take()) else {
            return Vec::new();
        };
        let mut closed = Vec::new();
        if entry.kind == SocketKind::Pair {
            if let Some(peer) = entry.pair_peer.take() {
                if let Some(target) = self.slots.get_mut(peer).and_then(|slot| slot.as_mut()) {
                    if target.kind == SocketKind::Pair && target.pair_peer == Some(id) {
                        target.pair_peer = None;
                        target.peer_write_closed = true;
                    }
                }
            }
        }
        if entry.listener {
            for index in 0..MAX_SOCKETS {
                let is_child = self.slots[index]
                    .as_ref()
                    .map(|child| child.parent_listener == Some(id))
                    .unwrap_or(false);
                if is_child {
                    if let Some(mut child) = self.slots[index].take() {
                        child.parent_listener = None;
                        let send_fin = child.kind == SocketKind::Tcp
                            && matches!(
                                child.core.state,
                                State::Established | State::CloseWait
                            )
                            && !child.fin_sent;
                        if send_fin {
                            child.fin_sent = true;
                        }
                        closed.push(ClosedSocket {
                            core: child.core,
                            send_fin,
                        });
                    }
                }
            }
        }
        for slot in self.slots.iter_mut() {
            if let Some(other) = slot.as_mut() {
                if other.listener {
                    other.accept_queue.retain(|queued| *queued != id);
                }
            }
        }
        let send_fin = entry.kind == SocketKind::Tcp
            && !entry.fin_sent
            && matches!(entry.core.state, State::Established | State::CloseWait);
        if send_fin {
            entry.fin_sent = true;
        }
        closed.push(ClosedSocket {
            core: entry.core,
            send_fin,
        });
        closed
    }

    pub fn release_owner(&mut self, owner: usize) -> Vec<ClosedSocket> {
        let mut closed = Vec::new();
        loop {
            let next = self.slots.iter().enumerate().find_map(|(index, slot)| {
                slot.as_ref()
                    .filter(|entry| entry.owner == owner)
                    .map(|_| index)
            });
            let Some(index) = next else {
                break;
            };
            closed.extend(self.release(index));
        }
        closed
    }
}

fn append_recv(buffer: &mut Vec<u8>, payload: &[u8]) {
    if buffer.len() < RECV_BUFFER_MAX {
        let room = RECV_BUFFER_MAX - buffer.len();
        let amount = room.min(payload.len());
        buffer.extend_from_slice(&payload[..amount]);
    }
}

