//! ANGEL BROWSER TCP — one client connection, enough for one `GET`.
//!
//! The kernel stack in `kernel/src/net/` stops at ICMP, so the browser carries
//! its own minimal TCP client: handshake, one request segment, in-order receive,
//! finish. It sends nothing the stack already sends (ARP and the link layer stay
//! in `net/`), and it deliberately leaves out what one page does not need:
//! options, retransmission queues, SACK, congestion control, timestamps and
//! more than one outstanding segment.
//!
//! The client is written against the [`Wire`] trait instead of the NIC, so the
//! host tests can run a whole handshake and a page transfer against a scripted
//! peer with no hardware and no network.

use alloc::vec::Vec;

pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;

pub const FLAG_FIN: u8 = 0x01;
pub const FLAG_SYN: u8 = 0x02;
pub const FLAG_RST: u8 = 0x04;
pub const FLAG_PSH: u8 = 0x08;
pub const FLAG_ACK: u8 = 0x10;

pub const HEADER_LEN: usize = 20;
/// Largest receive window this client advertises.
pub const WINDOW: u16 = 64240;
/// Upper bound for one response, so a hostile peer cannot exhaust the heap.
/// The HTTP package mirror and `update apply` download signed images through
/// this one-shot path, so the bound matches the update image limit.
pub const MAX_RESPONSE: usize = 17 * 1024 * 1024;
/// A SYN that earns no answer is sent again after this long.
pub const SYN_RETRY_MS: u64 = 500;
/// A silent connection is finished after this long without a segment.
pub const IDLE_MS: u64 = 1200;

/// One protocol the browser uses, as seen from the TCP client: send a transport
/// payload, take a transport payload, read the clock.
pub trait Wire {
    /// Our own address, needed for the TCP and UDP checksums.
    fn local_ip(&self) -> [u8; 4];
    /// Send one TCP segment or UDP datagram to the peer.
    fn send(&mut self, protocol: u8, payload: &[u8]) -> bool;
    /// Copy the next payload for this peer into `out`. Returns false when the
    /// wire holds nothing. Never blocks beyond one poll of the device.
    fn receive(&mut self, protocol: u8, out: &mut Vec<u8>) -> bool;
    /// Milliseconds since boot, bounded and monotonic enough for a deadline.
    fn now_ms(&mut self) -> u64;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TcpError {
    /// The NIC refused the frame, or the peer is not routable.
    SendFailed,
    /// The peer answered the handshake with RST.
    Reset,
    /// No SYN-ACK before the budget ran out.
    ConnectTimeout,
    /// The connection opened but the response never finished.
    Timeout,
    /// The peer sent more than [`MAX_RESPONSE`].
    TooLarge,
}

pub struct Segment<'a> {
    pub source_port: u16,
    pub destination_port: u16,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u8,
    pub window: u16,
    pub payload: &'a [u8],
}

/// Internet checksum over the TCP/UDP pseudo header and the segment.
pub fn checksum(source: [u8; 4], destination: [u8; 4], segment: &[u8]) -> u16 {
    let mut sum = 0u32;
    sum += u16::from_be_bytes([source[0], source[1]]) as u32;
    sum += u16::from_be_bytes([source[2], source[3]]) as u32;
    sum += u16::from_be_bytes([destination[0], destination[1]]) as u32;
    sum += u16::from_be_bytes([destination[2], destination[3]]) as u32;
    sum += 6; // pseudo-header protocol word: 0x00, 0x06 (TCP)
    sum += segment.len() as u32;
    let mut index = 0usize;
    while index + 1 < segment.len() {
        sum += u16::from_be_bytes([segment[index], segment[index + 1]]) as u32;
        index += 2;
    }
    if index < segment.len() {
        sum += (segment[index] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// Build one segment with a 20-byte header and no options.
pub fn build_segment(
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    payload: &[u8],
    source: [u8; 4],
    destination: [u8; 4],
) -> Vec<u8> {
    let mut segment = Vec::with_capacity(HEADER_LEN + payload.len());
    segment.extend_from_slice(&source_port.to_be_bytes());
    segment.extend_from_slice(&destination_port.to_be_bytes());
    segment.extend_from_slice(&sequence.to_be_bytes());
    segment.extend_from_slice(&acknowledgement.to_be_bytes());
    segment.push(5 << 4); // data offset 5 words, no reserved bits
    segment.push(flags);
    segment.extend_from_slice(&WINDOW.to_be_bytes());
    segment.extend_from_slice(&0u16.to_be_bytes()); // checksum placeholder
    segment.extend_from_slice(&0u16.to_be_bytes()); // urgent pointer
    segment.extend_from_slice(payload);
    let sum = checksum(source, destination, &segment);
    segment[16] = (sum >> 8) as u8;
    segment[17] = (sum & 0xFF) as u8;
    segment
}

/// Parse a segment. Rejects a header shorter than 20 bytes and a data offset
/// that points past the bytes received.
pub fn parse(segment: &[u8]) -> Option<Segment<'_>> {
    if segment.len() < HEADER_LEN {
        return None;
    }
    let header_len = (segment[12] >> 4) as usize * 4;
    if header_len < HEADER_LEN || header_len > segment.len() {
        return None;
    }
    Some(Segment {
        source_port: u16::from_be_bytes([segment[0], segment[1]]),
        destination_port: u16::from_be_bytes([segment[2], segment[3]]),
        sequence: u32::from_be_bytes([segment[4], segment[5], segment[6], segment[7]]),
        acknowledgement: u32::from_be_bytes([segment[8], segment[9], segment[10], segment[11]]),
        flags: segment[13],
        window: u16::from_be_bytes([segment[14], segment[15]]),
        payload: &segment[header_len..],
    })
}

/// Initial sequence number. The clock is the only entropy a kernel client has
/// before the handshake; it is not a security boundary here.
pub fn initial_sequence(now_ms: u64, port: u16) -> u32 {
    let mixed = now_ms
        .wrapping_mul(0x9E37_79B9)
        .wrapping_add(port as u64)
        .rotate_left(13);
    (mixed ^ (mixed >> 32)) as u32
}

/// Fetch the response body of one request.
///
/// Returns as soon as `stop` says the buffered bytes are a complete response, or
/// when the peer closes, or when the budget runs out with something in hand. A
/// budget that runs out with nothing in hand is an error: a silent page is not a
/// page.
pub fn get<W: Wire>(
    wire: &mut W,
    remote: [u8; 4],
    remote_port: u16,
    local_port: u16,
    request: &[u8],
    budget_ms: u64,
    stop: &dyn Fn(&[u8]) -> bool,
) -> Result<Vec<u8>, TcpError> {
    let source = wire.local_ip();
    let start = wire.now_ms();
    let deadline = start.saturating_add(budget_ms);
    let mut buffer: Vec<u8> = Vec::new();

    // Handshake. A SYN is retried every SYN_RETRY_MS while the budget lasts.
    let isn = initial_sequence(start, local_port);
    let mut send_sequence = isn.wrapping_add(1);
    let syn = build_segment(local_port, remote_port, isn, 0, FLAG_SYN, &[], source, remote);
    if !wire.send(PROTO_TCP, &syn) {
        return Err(TcpError::SendFailed);
    }
    let mut last_syn = start;
    // The loop yields the peer's SYN sequence, so the sequence number cannot be
    // read before the handshake put it there.
    let peer_syn = loop {
        if wire.now_ms() >= deadline {
            return Err(TcpError::ConnectTimeout);
        }
        if wire.receive(PROTO_TCP, &mut buffer) {
            if let Some(segment) = parse(&buffer) {
                if segment.destination_port == local_port && segment.source_port == remote_port {
                    if segment.flags & FLAG_RST != 0 {
                        return Err(TcpError::Reset);
                    }
                    if segment.flags & FLAG_SYN != 0 && segment.flags & FLAG_ACK != 0 {
                        break segment.sequence;
                    }
                }
            }
            continue;
        }
        if wire.now_ms().saturating_sub(last_syn) >= SYN_RETRY_MS {
            if !wire.send(PROTO_TCP, &syn) {
                return Err(TcpError::SendFailed);
            }
            last_syn = wire.now_ms();
            if last_syn + SYN_RETRY_MS > deadline {
                return Err(TcpError::ConnectTimeout);
            }
        }
    };

    let mut receive_sequence = peer_syn.wrapping_add(1);
    let ack = build_segment(
        local_port,
        remote_port,
        send_sequence,
        receive_sequence,
        FLAG_ACK,
        &[],
        source,
        remote,
    );
    if !wire.send(PROTO_TCP, &ack) {
        return Err(TcpError::SendFailed);
    }

    // One request segment. A page query is far below one MSS; if a caller ever
    // passes more, the extra bytes are a programming error, not a silent drop.
    let data = build_segment(
        local_port,
        remote_port,
        send_sequence,
        receive_sequence,
        FLAG_PSH | FLAG_ACK,
        request,
        source,
        remote,
    );
    if !wire.send(PROTO_TCP, &data) {
        return Err(TcpError::SendFailed);
    }
    send_sequence = send_sequence.wrapping_add(request.len() as u32);

    // Receive until the response is complete, the peer closes or the budget ends.
    let mut response: Vec<u8> = Vec::new();
    let mut idle_since = wire.now_ms();
    loop {
        let now = wire.now_ms();
        if now >= deadline {
            break;
        }
        let mut keep_going = false;
        if wire.receive(PROTO_TCP, &mut buffer) {
            keep_going = true;
            let Some(segment) = parse(&buffer) else { continue };
            if segment.destination_port != local_port || segment.source_port != remote_port {
                continue;
            }
            if segment.flags & FLAG_RST != 0 {
                if response.is_empty() {
                    return Err(TcpError::Reset);
                }
                break;
            }
            if !segment.payload.is_empty() {
                if segment.sequence == receive_sequence {
                    if response.len() + segment.payload.len() > MAX_RESPONSE {
                        return Err(TcpError::TooLarge);
                    }
                    response.extend_from_slice(segment.payload);
                    receive_sequence = receive_sequence.wrapping_add(segment.payload.len() as u32);
                    idle_since = now;
                    let ack = build_segment(
                        local_port,
                        remote_port,
                        send_sequence,
                        receive_sequence,
                        FLAG_ACK,
                        &[],
                        source,
                        remote,
                    );
                    if !wire.send(PROTO_TCP, &ack) {
                        return Err(TcpError::SendFailed);
                    }
                } else {
                    // Out of order: acknowledge what we do have, so the peer can
                    // start over from the hole. One page does not justify a
                    // reassembly queue. The duplicate traffic still proves the
                    // peer is alive, so a loss burst does not look like a stall.
                    idle_since = now;
                    let ack = build_segment(
                        local_port,
                        remote_port,
                        send_sequence,
                        receive_sequence,
                        FLAG_ACK,
                        &[],
                        source,
                        remote,
                    );
                    let _ = wire.send(PROTO_TCP, &ack);
                }
            }
            if segment.flags & FLAG_FIN != 0 {
                receive_sequence = receive_sequence.wrapping_add(1);
                let ack = build_segment(
                    local_port,
                    remote_port,
                    send_sequence,
                    receive_sequence,
                    FLAG_ACK | FLAG_FIN,
                    &[],
                    source,
                    remote,
                );
                let _ = wire.send(PROTO_TCP, &ack);
                break;
            }
        }
        if !keep_going && now.saturating_sub(idle_since) >= IDLE_MS {
            break;
        }
        if stop(&response) && !response.is_empty() {
            let fin = build_segment(
                local_port,
                remote_port,
                send_sequence,
                receive_sequence,
                FLAG_FIN | FLAG_ACK,
                &[],
                source,
                remote,
            );
            let _ = wire.send(PROTO_TCP, &fin);
            break;
        }
        if stop(&response) {
            break;
        }
    }

    if response.is_empty() {
        return Err(TcpError::Timeout);
    }
    Ok(response)
}

/// One connection that stays open for several exchanges.
///
/// [`get`] above is the one-shot path for plain HTTP. TLS needs at least three
/// round trips in both directions: ClientHello, the server flight with the
/// certificate, Finished, then the request and the response. This type keeps the
/// sequence numbers and the deadline while that happens, and hands the payloads
/// to the TLS record layer.
pub struct Connection<W: Wire> {
    wire: W,
    source: [u8; 4],
    remote: [u8; 4],
    local_port: u16,
    remote_port: u16,
    send_sequence: u32,
    receive_sequence: u32,
    deadline: u64,
    closed: bool,
    /// The peer sent its last byte; what is in `early` may still be read.
    finished: bool,
    /// Sent bytes without an acknowledgement, and when they left.
    unacked: Vec<(u32, Vec<u8>)>,
    sent_at: u64,
    /// Segments that arrived before the ones in front of them.
    early: Vec<(u32, Vec<u8>, bool)>,
}

/// Payload of one sent segment.
const SEND_CHUNK: usize = 1360;
/// Segments kept while one in front of them is missing.
const MAX_EARLY: usize = 64;
/// Unacknowledged bytes are sent again after this time.
const RESEND_MS: u64 = 700;
/// A transfer that keeps moving gets at least this much more time.
const PROGRESS_MS: u64 = 6_000;

impl<W: Wire> Connection<W> {
    /// Open the connection: SYN, SYN-ACK, ACK. The whole exchange, including the
    /// later reads and writes, must finish before `budget_ms` from now.
    pub fn open(
        mut wire: W,
        remote: [u8; 4],
        remote_port: u16,
        local_port: u16,
        budget_ms: u64,
    ) -> Result<Self, TcpError> {
        let source = wire.local_ip();
        let start = wire.now_ms();
        let deadline = start.saturating_add(budget_ms);
        let isn = initial_sequence(start, local_port);
        let syn = build_segment(local_port, remote_port, isn, 0, FLAG_SYN, &[], source, remote);
        if !wire.send(PROTO_TCP, &syn) {
            return Err(TcpError::SendFailed);
        }
        let mut buffer: Vec<u8> = Vec::new();
        let mut last_syn = start;
        let peer_syn = loop {
            if wire.now_ms() >= deadline {
                return Err(TcpError::ConnectTimeout);
            }
            if wire.receive(PROTO_TCP, &mut buffer) {
                if let Some(segment) = parse(&buffer) {
                    if segment.destination_port == local_port
                        && segment.source_port == remote_port
                    {
                        if segment.flags & FLAG_RST != 0 {
                            return Err(TcpError::Reset);
                        }
                        if segment.flags & FLAG_SYN != 0 && segment.flags & FLAG_ACK != 0 {
                            break segment.sequence;
                        }
                    }
                }
                continue;
            }
            if wire.now_ms().saturating_sub(last_syn) >= SYN_RETRY_MS {
                if !wire.send(PROTO_TCP, &syn) {
                    return Err(TcpError::SendFailed);
                }
                last_syn = wire.now_ms();
            }
        };
        let receive_sequence = peer_syn.wrapping_add(1);
        let send_sequence = isn.wrapping_add(1);
        let ack = build_segment(
            local_port,
            remote_port,
            send_sequence,
            receive_sequence,
            FLAG_ACK,
            &[],
            source,
            remote,
        );
        if !wire.send(PROTO_TCP, &ack) {
            return Err(TcpError::SendFailed);
        }
        Ok(Connection {
            wire,
            source,
            remote,
            local_port,
            remote_port,
            send_sequence,
            receive_sequence,
            deadline,
            closed: false,
            finished: false,
            unacked: Vec::new(),
            sent_at: start,
            early: Vec::new(),
        })
    }

    /// Move the deadline without reopening: the handshake and the response share
    /// one budget, so the caller only extends it when it knows why.
    pub fn set_budget(&mut self, budget_ms: u64) {
        self.deadline = self.wire.now_ms().saturating_add(budget_ms);
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Send bytes in segments. False means they did not leave.
    pub fn send(&mut self, data: &[u8]) -> bool {
        if self.closed {
            return false;
        }
        for part in data.chunks(SEND_CHUNK) {
            let sequence = self.send_sequence;
            if !self.send_part(sequence, part) {
                return false;
            }
            self.unacked.push((sequence, part.to_vec()));
            self.send_sequence = sequence.wrapping_add(part.len() as u32);
        }
        self.sent_at = self.wire.now_ms();
        true
    }

    fn send_part(&mut self, sequence: u32, part: &[u8]) -> bool {
        let segment = build_segment(
            self.local_port, self.remote_port, sequence, self.receive_sequence,
            FLAG_PSH | FLAG_ACK, part, self.source, self.remote,
        );
        self.wire.send(PROTO_TCP, &segment)
    }

    /// Wait for the next in-order payload. `None` means the deadline passed, the
    /// peer closed, or the peer reset the connection.
    pub fn receive(&mut self) -> Option<Vec<u8>> {
        let mut buffer: Vec<u8> = Vec::new();
        while !self.closed {
            if let Some(payload) = self.take_early() {
                return Some(payload);
            }
            if self.finished {
                self.closed = true;
                return None;
            }
            let now = self.wire.now_ms();
            if now >= self.deadline {
                return None;
            }
            if !self.wire.receive(PROTO_TCP, &mut buffer) {
                if !self.unacked.is_empty() && now.saturating_sub(self.sent_at) >= RESEND_MS {
                    self.sent_at = now;
                    let lost = core::mem::take(&mut self.unacked);
                    for (sequence, part) in &lost {
                        let _ = self.send_part(*sequence, part);
                    }
                    self.unacked = lost;
                }
                continue;
            }
            let Some(segment) = parse(&buffer) else {
                continue;
            };
            if segment.destination_port != self.local_port
                || segment.source_port != self.remote_port
            {
                continue;
            }
            if segment.flags & FLAG_RST != 0 {
                self.closed = true;
                return None;
            }
            if segment.flags & FLAG_ACK != 0 {
                let seen = segment.acknowledgement;
                self.unacked.retain(|(sequence, part)| {
                    (seen.wrapping_sub(sequence.wrapping_add(part.len() as u32)) as i32) < 0
                });
            }
            let last = segment.flags & FLAG_FIN != 0;
            if segment.payload.is_empty() && !last {
                continue;
            }
            // Bytes before the expected one were here already.
            let old = self.receive_sequence.wrapping_sub(segment.sequence) as i32;
            if old > 0 && old as usize >= segment.payload.len() + last as usize {
                let ack = self.acknowledgement();
                let _ = self.wire.send(PROTO_TCP, &ack);
                continue;
            }
            let skip = old.max(0) as usize;
            let sequence = segment.sequence.wrapping_add(skip as u32);
            let payload = segment.payload[skip.min(segment.payload.len())..].to_vec();
            if self.early.len() < MAX_EARLY && !self.early.iter().any(|(other, _, _)| *other == sequence) {
                self.early.push((sequence, payload, last));
            }
            if old < 0 {
                // A hole: ask for the missing segment, keep this one.
                let ack = self.acknowledgement();
                let _ = self.wire.send(PROTO_TCP, &ack);
            }
        }
        None
    }

    /// The next bytes in order, acknowledged.
    fn take_early(&mut self) -> Option<Vec<u8>> {
        loop {
            let expected = self.receive_sequence;
            let index = self.early.iter().position(|(sequence, _, _)| expected.wrapping_sub(*sequence) as i32 >= 0)?;
            let (sequence, payload, last) = self.early.swap_remove(index);
            let skip = (expected.wrapping_sub(sequence) as usize).min(payload.len());
            let payload = if skip == 0 { payload } else { payload[skip..].to_vec() };
            self.receive_sequence = expected.wrapping_add(payload.len() as u32 + last as u32);
            self.finished |= last;
            let ack = self.acknowledgement();
            if !self.wire.send(PROTO_TCP, &ack) {
                self.closed = true;
                return None;
            }
            if !payload.is_empty() {
                self.deadline = self.deadline.max(self.wire.now_ms().saturating_add(PROGRESS_MS));
                return Some(payload);
            }
            if last {
                return None;
            }
        }
    }

    fn acknowledgement(&self) -> Vec<u8> {
        build_segment(
            self.local_port,
            self.remote_port,
            self.send_sequence,
            self.receive_sequence,
            FLAG_ACK,
            &[],
            self.source,
            self.remote,
        )
    }

    /// Send FIN and forget the connection. Nothing waits for the peer's FIN: the
    /// page is already in hand, and one page does not justify a state machine.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        let fin = build_segment(
            self.local_port,
            self.remote_port,
            self.send_sequence,
            self.receive_sequence,
            FLAG_FIN | FLAG_ACK,
            &[],
            self.source,
            self.remote,
        );
        let _ = self.wire.send(PROTO_TCP, &fin);
        self.send_sequence = self.send_sequence.wrapping_add(1);
        self.closed = true;
    }
}

/// Send one datagram and wait for the answer. Used for the DNS query.
pub fn udp_exchange<W: Wire>(
    wire: &mut W,
    remote: [u8; 4],
    remote_port: u16,
    local_port: u16,
    request: &[u8],
    budget_ms: u64,
    stop: &dyn Fn(&[u8]) -> bool,
) -> Result<Vec<u8>, TcpError> {
    let source = wire.local_ip();
    let datagram = build_datagram(local_port, remote_port, request, source, remote);
    if !wire.send(PROTO_UDP, &datagram) {
        return Err(TcpError::SendFailed);
    }
    let deadline = wire.now_ms().saturating_add(budget_ms);
    let mut buffer: Vec<u8> = Vec::new();
    let mut resent = false;
    loop {
        if wire.now_ms() >= deadline {
            return Err(TcpError::Timeout);
        }
        if wire.receive(PROTO_UDP, &mut buffer) {
            let Some((source_port, payload)) = parse_datagram(&buffer) else {
                continue;
            };
            if source_port != remote_port {
                continue;
            }
            if stop(payload) {
                return Ok(payload.to_vec());
            }
            continue;
        }
        if !resent && wire.now_ms() + 250 < deadline {
            let _ = wire.send(PROTO_UDP, &datagram);
            resent = true;
        }
    }
}

/// UDP checksum is optional in IPv4 when it is zero, and QEMU's slirp accepts
/// that; the browser sends zero rather than compute a value nothing verifies.
pub fn build_datagram(
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
    _source: [u8; 4],
    _destination: [u8; 4],
) -> Vec<u8> {
    let mut datagram = Vec::with_capacity(8 + payload.len());
    datagram.extend_from_slice(&source_port.to_be_bytes());
    datagram.extend_from_slice(&destination_port.to_be_bytes());
    datagram.extend_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
    datagram.extend_from_slice(&0u16.to_be_bytes());
    datagram.extend_from_slice(payload);
    datagram
}

pub fn parse_datagram(datagram: &[u8]) -> Option<(u16, &[u8])> {
    if datagram.len() < 8 {
        return None;
    }
    let length = u16::from_be_bytes([datagram[4], datagram[5]]) as usize;
    if length < 8 || length > datagram.len() {
        return None;
    }
    Some((
        u16::from_be_bytes([datagram[0], datagram[1]]),
        &datagram[8..length],
    ))
}
