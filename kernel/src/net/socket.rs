//! ANGEL NET SOCKET — the socket table between the transports and descriptors.
//!
//! The table is transport-agnostic and free of device code: it takes parsed
//! datagrams and segments, keeps the per-socket state, and returns the segments
//! that must be transmitted. [`super::sockfd`] owns the kernel copy of the table
//! and does the locking and the transmitting, so this module can be exercised on
//! the host.
//!
//! Socket identifiers are small integers that index the table. They are what the
//! descriptor layer stores in its file table; a file descriptor number is not a
//! socket id and this module never assumes it is one.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use super::ipv4::Ipv4;
use super::tcp::{self, Connection, Outgoing, State};

pub const MAX_SOCKETS: usize = 8;
pub const MAX_BACKLOG: usize = 4;
/// Datagrams held per UDP socket before new ones are dropped.
pub const QUEUE_DEPTH: usize = 4;
/// Largest datagram accepted into a receive queue.
pub const DATAGRAM_MAX: usize = 512;
/// First ephemeral port; the rest of the port space stays reserved.
pub const EPHEMERAL_BASE: u16 = 49152;

pub const KIND_TCP: u8 = 1;
pub const KIND_UDP: u8 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Endpoint {
    pub address: Ipv4,
    pub port: u16,
}

impl Endpoint {
    pub const fn new(address: Ipv4, port: u16) -> Self {
        Endpoint { address, port }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    NoTableSpace,
    InvalidSocket,
    AddressInUse,
    AlreadyConnected,
    WouldBlock,
    Refused,
    Timeout,
    Reset,
    NotConnected,
    MessageTooLong,
}

impl Error {
    /// Negative errno values, as the syscall boundary returns them.
    pub const fn code(self) -> i64 {
        match self {
            Error::NoTableSpace => -12,
            Error::InvalidSocket => -9,
            Error::AddressInUse => -98,
            Error::AlreadyConnected => -106,
            Error::WouldBlock => -11,
            Error::Refused => -111,
            Error::Timeout => -110,
            Error::Reset => -104,
            Error::NotConnected => -107,
            Error::MessageTooLong => -90,
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Error::NoTableSpace => "socket table full",
            Error::InvalidSocket => "bad socket",
            Error::AddressInUse => "address already in use",
            Error::AlreadyConnected => "socket is already connected",
            Error::WouldBlock => "no data available",
            Error::Refused => "connection refused",
            Error::Timeout => "connection timed out",
            Error::Reset => "connection reset by peer",
            Error::NotConnected => "socket is not connected",
            Error::MessageTooLong => "message too long for a datagram",
        }
    }
}

fn from_tcp(error: tcp::Error) -> Error {
    match error {
        tcp::Error::Refused => Error::Refused,
        tcp::Error::Reset => Error::Reset,
        tcp::Error::Timeout => Error::Timeout,
    }
}

struct UdpSocket {
    local_port: u16,
    bound: bool,
    remote: Option<Endpoint>,
    queue: VecDeque<(Endpoint, Vec<u8>)>,
    dropped: u64,
    /// An ICMP unreachable that arrived for this socket.
    error: Option<Error>,
}

struct TcpSocket {
    connection: Connection,
    parent: Option<u32>,
    listening: bool,
    backlog: usize,
    /// Child sockets waiting for `accept`.
    pending: VecDeque<u32>,
    /// The child was already handed to the listener's accept queue.
    queued: bool,
    /// The application closed this socket; the entry stays until the close
    /// finishes, so retransmissions keep working.
    closing: bool,
}

enum Inner {
    Free,
    Udp(UdpSocket),
    Tcp(TcpSocket),
}

/// What `send` produced. The caller transmits it.
pub enum Send {
    Datagram {
        local_port: u16,
        remote: Endpoint,
        payload: Vec<u8>,
    },
    Segments(Vec<Outgoing>),
}

pub struct SocketTable {
    sockets: [Inner; MAX_SOCKETS],
    local: Ipv4,
    next_port: u16,
    /// Initial sequence number source. This is a counter, not a random value:
    /// there is no entropy source in this slice, and the table documents that
    /// instead of implying sequence unpredictability.
    next_iss: u32,
    pub udp_received: u64,
    pub udp_delivered: u64,
    pub udp_dropped: u64,
    pub udp_unmatched: u64,
    pub tcp_received: u64,
    pub tcp_resets: u64,
    pub tcp_refused: u64,
}

impl SocketTable {
    pub const fn new() -> Self {
        SocketTable {
            sockets: [const { Inner::Free }; MAX_SOCKETS],
            local: [0; 4],
            next_port: EPHEMERAL_BASE,
            next_iss: 0x2000_0000,
            udp_received: 0,
            udp_delivered: 0,
            udp_dropped: 0,
            udp_unmatched: 0,
            tcp_received: 0,
            tcp_resets: 0,
            tcp_refused: 0,
        }
    }

    pub fn set_local(&mut self, address: Ipv4) {
        self.local = address;
    }

    fn issue_iss(&mut self) -> u32 {
        let value = self.next_iss;
        self.next_iss = self.next_iss.wrapping_add(0x0001_0000);
        value
    }

    fn inner(&self, id: u32) -> Result<&Inner, Error> {
        match self.sockets.get(id as usize) {
            Some(Inner::Free) | None => Err(Error::InvalidSocket),
            Some(entry) => Ok(entry),
        }
    }

    fn inner_mut(&mut self, id: u32) -> Result<&mut Inner, Error> {
        match self.sockets.get_mut(id as usize) {
            Some(Inner::Free) | None => Err(Error::InvalidSocket),
            Some(entry) => Ok(entry),
        }
    }

    fn allocate(&mut self, entry: Inner) -> Result<u32, Error> {
        for (index, slot) in self.sockets.iter_mut().enumerate() {
            if matches!(slot, Inner::Free) {
                *slot = entry;
                return Ok(index as u32);
            }
        }
        Err(Error::NoTableSpace)
    }

    fn port_in_use(&self, port: u16) -> bool {
        self.sockets.iter().any(|entry| match entry {
            Inner::Udp(socket) => socket.bound && socket.local_port == port,
            Inner::Tcp(socket) => socket.connection.local_port == port,
            Inner::Free => false,
        })
    }

    fn ephemeral_port(&mut self) -> Option<u16> {
        for _ in 0..(u16::MAX - EPHEMERAL_BASE) {
            let port = self.next_port;
            self.next_port = if self.next_port == u16::MAX {
                EPHEMERAL_BASE
            } else {
                self.next_port + 1
            };
            if !self.port_in_use(port) {
                return Some(port);
            }
        }
        None
    }

    pub fn socket(&mut self, kind: u8) -> Result<u32, Error> {
        match kind {
            KIND_TCP => self.allocate(Inner::Tcp(TcpSocket {
                connection: Connection::new(),
                parent: None,
                listening: false,
                backlog: MAX_BACKLOG,
                pending: VecDeque::new(),
                queued: false,
                closing: false,
            })),
            KIND_UDP => self.allocate(Inner::Udp(UdpSocket {
                local_port: 0,
                bound: false,
                remote: None,
                queue: VecDeque::new(),
                dropped: 0,
                error: None,
            })),
            _ => Err(Error::InvalidSocket),
        }
    }

    /// Bind a local port; zero asks for an ephemeral one. Returns the port.
    pub fn bind(&mut self, id: u32, port: u16) -> Result<u16, Error> {
        let local = self.local;
        if port != 0 && self.port_in_use(port) {
            return Err(Error::AddressInUse);
        }
        let chosen = if port == 0 {
            match self.ephemeral_port() {
                Some(port) => port,
                None => return Err(Error::NoTableSpace),
            }
        } else {
            port
        };
        match self.inner_mut(id)? {
            Inner::Udp(socket) => {
                if socket.bound {
                    return Err(Error::AddressInUse);
                }
                socket.local_port = chosen;
                socket.bound = true;
                Ok(chosen)
            }
            Inner::Tcp(socket) => {
                if socket.connection.state != State::Closed && socket.connection.state != State::Listen
                {
                    return Err(Error::AddressInUse);
                }
                socket.connection.local_ip = local;
                socket.connection.local_port = chosen;
                Ok(chosen)
            }
            Inner::Free => Err(Error::InvalidSocket),
        }
    }

    /// TCP active open, and UDP "remember the peer" so that `send` needs no
    /// address. Returns the SYN for TCP.
    pub fn connect(&mut self, id: u32, remote: Endpoint, now: u64) -> Result<Vec<Outgoing>, Error> {
        let local = self.local;
        let needs_port = match self.inner(id)? {
            Inner::Udp(socket) => !socket.bound,
            Inner::Tcp(socket) => socket.connection.local_port == 0,
            Inner::Free => false,
        };
        let fresh_port = if needs_port {
            match self.ephemeral_port() {
                Some(port) => Some(port),
                None => return Err(Error::NoTableSpace),
            }
        } else {
            None
        };
        let iss = self.issue_iss();
        let mut out = Vec::new();
        match self.inner_mut(id)? {
            Inner::Udp(socket) => {
                if socket.remote.is_some() {
                    return Err(Error::AlreadyConnected);
                }
                if let Some(port) = fresh_port {
                    socket.local_port = port;
                    socket.bound = true;
                }
                socket.remote = Some(remote);
                Ok(out)
            }
            Inner::Tcp(socket) => {
                if socket.connection.state != State::Closed {
                    return Err(Error::AlreadyConnected);
                }
                if let Some(port) = fresh_port {
                    socket.connection.local_port = port;
                }
                socket.connection.local_ip = local;
                socket.closing = false;
                out.push(socket.connection.connect(remote.address, remote.port, now, iss));
                Ok(out)
            }
            Inner::Free => Err(Error::InvalidSocket),
        }
    }

    pub fn listen(&mut self, id: u32, backlog: usize) -> Result<(), Error> {
        let local = self.local;
        match self.inner_mut(id)? {
            Inner::Tcp(socket) => {
                if socket.connection.state != State::Closed
                    && socket.connection.state != State::Listen
                {
                    return Err(Error::AlreadyConnected);
                }
                let port = socket.connection.local_port;
                if port == 0 {
                    return Err(Error::NotConnected);
                }
                socket.connection.listen(local, port);
                socket.listening = true;
                socket.backlog = backlog.clamp(1, MAX_BACKLOG);
                Ok(())
            }
            _ => Err(Error::InvalidSocket),
        }
    }

    /// Pop one established child. `WouldBlock` when the queue is empty.
    pub fn accept(&mut self, id: u32) -> Result<u32, Error> {
        match self.inner_mut(id)? {
            Inner::Tcp(socket) if socket.listening => {
                socket.pending.pop_front().ok_or(Error::WouldBlock)
            }
            _ => Err(Error::InvalidSocket),
        }
    }

    /// Peer of socket `id`, for the listener's report.
    pub fn peer(&self, id: u32) -> Option<Endpoint> {
        match self.sockets.get(id as usize) {
            Some(Inner::Tcp(socket)) if !socket.listening => Some(Endpoint::new(
                socket.connection.remote_ip,
                socket.connection.remote_port,
            )),
            Some(Inner::Udp(socket)) => socket.remote,
            _ => None,
        }
    }

    pub fn send(&mut self, id: u32, data: &[u8], now: u64) -> Result<Send, Error> {
        match self.inner_mut(id)? {
            Inner::Udp(socket) => {
                if data.len() > DATAGRAM_MAX {
                    return Err(Error::MessageTooLong);
                }
                let remote = socket.remote.ok_or(Error::NotConnected)?;
                Ok(Send::Datagram {
                    local_port: socket.local_port,
                    remote,
                    payload: data.to_vec(),
                })
            }
            Inner::Tcp(socket) => {
                if socket.closing {
                    return Err(Error::NotConnected);
                }
                if let Some(error) = socket.connection.error() {
                    return Err(from_tcp(error));
                }
                if socket.connection.state != State::Established
                    && socket.connection.state != State::CloseWait
                {
                    return Err(Error::NotConnected);
                }
                let segments = socket.connection.write(data, now);
                if segments.is_empty() {
                    return Err(Error::WouldBlock);
                }
                Ok(Send::Segments(segments))
            }
            Inner::Free => Err(Error::InvalidSocket),
        }
    }

    /// Copy received bytes. `Ok(0)` means end of stream for a TCP socket whose
    /// peer has closed; UDP never returns zero for a queued datagram.
    pub fn try_recv(&mut self, id: u32, buffer: &mut [u8]) -> Result<usize, Error> {
        match self.inner_mut(id)? {
            Inner::Udp(socket) => {
                if let Some(error) = socket.error.take() {
                    return Err(error);
                }
                let Some((_, payload)) = socket.queue.pop_front() else {
                    return Err(Error::WouldBlock);
                };
                let count = buffer.len().min(payload.len());
                buffer[..count].copy_from_slice(&payload[..count]);
                Ok(count)
            }
            Inner::Tcp(socket) => {
                if let Some(error) = socket.connection.error() {
                    return Err(from_tcp(error));
                }
                let count = socket.connection.try_read(buffer);
                if count > 0 {
                    return Ok(count);
                }
                if socket.connection.peer_fin() {
                    return Ok(0);
                }
                Err(Error::WouldBlock)
            }
            Inner::Free => Err(Error::InvalidSocket),
        }
    }

    /// Close one side. A TCP socket stays in the table while the close runs, so
    /// its retransmissions still work; [`Self::tick`] reclaims the slot when the
    /// state machine reaches CLOSED.
    pub fn close(&mut self, id: u32, now: u64) -> Result<Vec<Outgoing>, Error> {
        let mut out = Vec::new();
        let release;
        match self.inner_mut(id)? {
            Inner::Udp(_) => release = true,
            Inner::Tcp(socket) => {
                if socket.listening {
                    release = true;
                } else {
                    out.extend(socket.connection.close(now));
                    socket.closing = true;
                    release = socket.connection.state == State::Closed;
                }
            }
            Inner::Free => return Err(Error::InvalidSocket),
        }
        if release {
            self.sockets[id as usize] = Inner::Free;
        }
        Ok(out)
    }

    /// Deliver one verified datagram. Returns false when no socket waits for
    /// `destination_port`, which is the caller's signal to count the datagram as
    /// unmatched.
    pub fn on_udp(&mut self, destination_port: u16, source: Endpoint, payload: &[u8]) -> bool {
        self.udp_received += 1;
        if payload.len() > DATAGRAM_MAX {
            self.udp_dropped += 1;
            return true;
        }
        let mut delivered = false;
        let mut dropped = 0u64;
        let mut queued = 0u64;
        for entry in self.sockets.iter_mut() {
            let Inner::Udp(socket) = entry else {
                continue;
            };
            if !socket.bound || socket.local_port != destination_port {
                continue;
            }
            // A connected socket only accepts its peer, so one port cannot be
            // hijacked by an unrelated sender.
            if let Some(remote) = socket.remote {
                if remote != source {
                    continue;
                }
            }
            delivered = true;
            if socket.queue.len() >= QUEUE_DEPTH {
                socket.queue.pop_front();
                socket.dropped += 1;
                dropped += 1;
            }
            socket.queue.push_back((source, payload.to_vec()));
            queued += 1;
        }
        self.udp_delivered += queued;
        self.udp_dropped += dropped;
        if !delivered {
            self.udp_unmatched += 1;
        }
        delivered
    }

    /// Apply one verified segment. Returns the segments the caller must send.
    pub fn on_tcp(&mut self, segment: &tcp::Segment, now: u64) -> Vec<Outgoing> {
        self.tcp_received += 1;
        let mut out = Vec::new();

        let connection_index = self.sockets.iter().position(|entry| match entry {
            Inner::Tcp(socket) => {
                !socket.listening
                    && socket.connection.local_port == segment.destination_port
                    && socket.connection.remote_port == segment.source_port
                    && socket.connection.remote_ip == segment.source_ip
            }
            _ => false,
        });
        if let Some(index) = connection_index {
            let mut advanced_parent = None;
            if let Inner::Tcp(socket) = &mut self.sockets[index] {
                let reaction = socket.connection.on_segment(segment, now);
                out.extend(reaction.out);
                if socket.connection.state == State::Closed {
                    socket.closing = true;
                }
                if let Some(parent) = socket.parent {
                    if !socket.queued && socket.connection.state == State::Established {
                        socket.queued = true;
                        advanced_parent = Some(parent);
                    }
                }
            }
            if let Some(parent) = advanced_parent {
                if let Some(Inner::Tcp(listener)) = self.sockets.get_mut(parent as usize) {
                    if listener.pending.len() < listener.backlog {
                        listener.pending.push_back(index as u32);
                    }
                }
            }
            return out;
        }

        let listener_index = self.sockets.iter().position(|entry| match entry {
            Inner::Tcp(socket) => {
                socket.listening && socket.connection.local_port == segment.destination_port
            }
            _ => false,
        });
        if let Some(index) = listener_index {
            if segment.flags & (tcp::FLAG_SYN | tcp::FLAG_ACK | tcp::FLAG_RST) == tcp::FLAG_SYN {
                let iss = self.issue_iss();
                let child = match &mut self.sockets[index] {
                    Inner::Tcp(listener) => listener.connection.accept_syn(segment, now, iss),
                    _ => None,
                };
                match child {
                    Some((connection, synack)) => {
                        let created = self.allocate(Inner::Tcp(TcpSocket {
                            connection,
                            parent: Some(index as u32),
                            listening: false,
                            backlog: 0,
                            pending: VecDeque::new(),
                            queued: false,
                            closing: false,
                        }));
                        if created.is_ok() {
                            out.push(synack);
                        } else {
                            // The table is full: refuse the handshake so the
                            // peer fails fast instead of retrying.
                            self.tcp_resets += 1;
                            out.push(Connection::reset_for(segment));
                        }
                    }
                    None => {
                        // Not a SYN the listener can accept (a stray ACK, or a
                        // SYN with ACK set); answer with a reset.
                        self.tcp_resets += 1;
                        out.push(Connection::reset_for(segment));
                    }
                }
                return out;
            }
        }

        // Nothing owns this segment: answer with a reset so the peer fails fast
        // instead of retransmitting until it times out.
        self.tcp_resets += 1;
        out.push(Connection::reset_for(segment));
        out
    }

    /// An ICMP destination-unreachable, code 3 (port unreachable), quoting a
    /// datagram we sent. It ends the matching TCP attempt with REFUSED; it must
    /// never panic and never invent state for an unknown peer.
    pub fn on_unreachable(&mut self, source: Ipv4, destination_port: u16) -> bool {
        let mut matched = false;
        for entry in self.sockets.iter_mut() {
            match entry {
                Inner::Tcp(socket) => {
                    if !socket.listening
                        && socket.connection.remote_ip == source
                        && socket.connection.local_port == destination_port
                        && socket.connection.state != State::Closed
                    {
                        socket.connection.refuse();
                        socket.closing = true;
                        matched = true;
                    }
                }
                Inner::Udp(socket) => {
                    if let Some(remote) = socket.remote {
                        if remote.address == source {
                            socket.error = Some(Error::Refused);
                            matched = true;
                        }
                    }
                }
                Inner::Free => {}
            }
        }
        if matched {
            self.tcp_refused += 1;
        }
        matched
    }

    /// Timer work for every socket: retransmit, give up, end TIME_WAIT, and
    /// reclaim entries whose close finished.
    pub fn tick(&mut self, now: u64) -> Vec<Outgoing> {
        let mut out = Vec::new();
        for index in 0..MAX_SOCKETS {
            let mut release = false;
            if let Inner::Tcp(socket) = &mut self.sockets[index] {
                if let Some(segment) = socket.connection.poll(now) {
                    out.push(segment);
                }
                // A socket that ended with an error stays in the table until
                // the caller has seen that error through `take_error` or
                // `close`; freeing it here would turn a refusal into a stale
                // socket id.
                if socket.connection.state == State::Closed
                    && socket.closing
                    && socket.connection.error().is_none()
                {
                    release = true;
                }
            }
            if release {
                self.sockets[index] = Inner::Free;
            }
        }
        out
    }

    pub fn state(&self, id: u32) -> Option<State> {
        match self.sockets.get(id as usize) {
            Some(Inner::Tcp(socket)) => Some(socket.connection.state),
            Some(Inner::Udp(_)) => Some(State::Closed),
            _ => None,
        }
    }

    /// True when the descriptor layer should report the socket as readable.
    pub fn readable(&self, id: u32) -> bool {
        match self.sockets.get(id as usize) {
            Some(Inner::Udp(socket)) => !socket.queue.is_empty() || socket.error.is_some(),
            Some(Inner::Tcp(socket)) => {
                socket.connection.buffered() > 0
                    || socket.connection.peer_fin()
                    || socket.connection.error().is_some()
            }
            _ => false,
        }
    }

    pub fn take_error(&mut self, id: u32) -> Option<Error> {
        match self.sockets.get_mut(id as usize) {
            Some(Inner::Udp(socket)) => socket.error.take(),
            Some(Inner::Tcp(socket)) => socket.connection.error().map(from_tcp),
            _ => None,
        }
    }

    pub fn count(&self) -> usize {
        self.sockets
            .iter()
            .filter(|entry| !matches!(entry, Inner::Free))
            .count()
    }

    pub fn udp_count(&self) -> usize {
        self.sockets
            .iter()
            .filter(|entry| matches!(entry, Inner::Udp(_)))
            .count()
    }

    pub fn tcp_count(&self) -> usize {
        self.sockets
            .iter()
            .filter(|entry| matches!(entry, Inner::Tcp(_)))
            .count()
    }

    pub fn listening_count(&self) -> usize {
        self.sockets
            .iter()
            .filter(|entry| matches!(entry, Inner::Tcp(socket) if socket.listening))
            .count()
    }

    pub fn dropped(&self, id: u32) -> u64 {
        match self.sockets.get(id as usize) {
            Some(Inner::Udp(socket)) => socket.dropped,
            _ => 0,
        }
    }
}
