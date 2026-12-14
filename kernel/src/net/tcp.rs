//! ANGEL NET TCP — a connection state machine driven by received segments.
//!
//! Nothing here touches a device. A [`Connection`] owns its sequence numbers,
//! its retransmission timer and its receive buffer, and every received segment
//! is applied through [`Connection::on_segment`]. The caller transmits the
//! [`Outgoing`] segments that come back and calls [`Connection::poll`] for the
//! timer. That split is what lets the handshake, retransmission, close and reset
//! paths run as host tests without hardware.
//!
//! Sequence numbers are 32-bit and wrap. Every comparison goes through
//! [`seq_lt`] / [`seq_le`], never through `<` on the raw values.
//!
//! Out-of-order segments are held in a small window (four segments). A segment
//! that lands ahead of the in-order point is stored and acknowledged with the
//! current receive point; when the gap fills, the held segments are drained in
//! order. Anything beyond the window is dropped and the peer retransmits. This
//! is a real reassembly window, but a deliberately small one: there is no
//! selective acknowledgement and no large receive queue.
//!
//! Deliberate limits, stated so they are not mistaken for features:
//! - no window scaling, no timestamps, no SACK, no urgent data;
//! - one retransmission timer for the oldest unacknowledged segment
//!   (go-back-N on timeout, not per-segment timers);
//! - a fixed 536-byte sender segment size, no path-MTU discovery;
//! - TIME_WAIT waits [`TIME_WAIT_MS`] (4 s), not the RFC 793 two minutes.

use alloc::vec::Vec;

use super::checksum;
use super::ipv4::Ipv4;
use super::packet::Packet;

pub const HEADER_MIN: usize = 20;
pub const PROTOC_TCP: u8 = 6;

pub const FLAG_FIN: u8 = 0x01;
pub const FLAG_SYN: u8 = 0x02;
pub const FLAG_RST: u8 = 0x04;
pub const FLAG_PSH: u8 = 0x08;
pub const FLAG_ACK: u8 = 0x10;
pub const FLAG_URG: u8 = 0x20;

/// Sender segment size. 536 bytes is the IPv4 minimum reassembly buffer size
/// from RFC 1122, so no peer has to reassemble more than it promised.
pub const MSS: usize = 536;
/// Advertised receive window, in bytes.
pub const RECEIVE_WINDOW: u16 = 4096;
/// Segments that may be in flight before the sender waits for an ACK.
pub const MAX_UNACKED: usize = 4;
/// Out-of-order segments kept for reassembly.
pub const MAX_OUT_OF_ORDER: usize = 4;
/// Bytes that may queue for the application before the peer is stalled.
pub const RX_CAPACITY: usize = 8192;
/// First retransmission timeout. It doubles on every retry.
pub const RTO_MS: u64 = 500;
pub const RTO_MAX_MS: u64 = 8000;
/// Retransmissions before the connection is declared dead.
pub const MAX_RETRIES: u8 = 5;
/// TIME_WAIT duration after the final ACK.
pub const TIME_WAIT_MS: u64 = 4000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Closed,
    Listen,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Closed => "CLOSED",
            State::Listen => "LISTEN",
            State::SynSent => "SYN-SENT",
            State::SynReceived => "SYN-RECEIVED",
            State::Established => "ESTABLISHED",
            State::FinWait1 => "FIN-WAIT-1",
            State::FinWait2 => "FIN-WAIT-2",
            State::CloseWait => "CLOSE-WAIT",
            State::Closing => "CLOSING",
            State::LastAck => "LAST-ACK",
            State::TimeWait => "TIME-WAIT",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The peer answered our SYN with a reset: nobody listens on that port.
    Refused,
    /// The connection was reset after the handshake.
    Reset,
    /// Retransmissions ran out without an acknowledgement.
    Timeout,
}

impl Error {
    pub fn text(self) -> &'static str {
        match self {
            Error::Refused => "connection refused",
            Error::Reset => "connection reset by peer",
            Error::Timeout => "connection timed out",
        }
    }
}

/// True when `a` is before `b` in the wrapping sequence space (RFC 1982, with
/// the 2^31 comparison from RFC 793).
pub fn seq_lt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

pub fn seq_le(a: u32, b: u32) -> bool {
    a == b || seq_lt(a, b)
}

/// One received segment, borrowed from the IPv4 payload.
pub struct Segment<'a> {
    pub source_ip: Ipv4,
    pub source_port: u16,
    pub destination_port: u16,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u8,
    pub window: u16,
    pub payload: &'a [u8],
}

impl<'a> Segment<'a> {
    /// Verify the checksum and the header length. A segment that fails here is
    /// dropped by the caller and counted; it never reaches a connection.
    pub fn parse(source: Ipv4, destination: Ipv4, bytes: &'a [u8]) -> Result<Segment<'a>, &'static str> {
        if bytes.len() < HEADER_MIN {
            return Err("tcp segment shorter than the 20-byte header");
        }
        let offset = (bytes[12] >> 4) as usize * 4;
        if offset < HEADER_MIN {
            return Err("tcp data offset is below the 5-word minimum");
        }
        if offset > bytes.len() {
            return Err("tcp data offset exceeds the segment");
        }
        let sum = checksum::pseudo_sum(source, destination, PROTOC_TCP, bytes.len() as u16);
        if checksum::finish(checksum::accumulate(sum, bytes)) != 0 {
            return Err("tcp checksum mismatch");
        }
        Ok(Segment {
            source_ip: source,
            source_port: u16::from_be_bytes([bytes[0], bytes[1]]),
            destination_port: u16::from_be_bytes([bytes[2], bytes[3]]),
            sequence: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            acknowledgement: u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            flags: bytes[13],
            window: u16::from_be_bytes([bytes[14], bytes[15]]),
            payload: &bytes[offset..],
        })
    }
}

/// A segment the caller must transmit. It carries the remote endpoint because
/// the connection never knows the local MAC address.
#[derive(Clone)]
pub struct Outgoing {
    pub local_port: u16,
    pub remote_ip: Ipv4,
    pub remote_port: u16,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u8,
    pub payload: Vec<u8>,
}

impl Outgoing {
    /// Number of sequence numbers this segment consumes.
    pub fn span(&self) -> u32 {
        let mut span = self.payload.len() as u32;
        if self.flags & FLAG_SYN != 0 {
            span += 1;
        }
        if self.flags & FLAG_FIN != 0 {
            span += 1;
        }
        span
    }

    fn end(&self) -> u32 {
        self.sequence.wrapping_add(self.span())
    }
}

/// Append a TCP segment with a computed checksum. The IPv4 header must already
/// be in `out` with `HEADER_MIN + payload` as its payload length.
pub fn write_segment(out: &mut Packet, source: Ipv4, segment: &Outgoing) -> bool {
    let length = HEADER_MIN + segment.payload.len();
    let start = out.len();
    let ok = out.push_u16_be(segment.local_port)
        && out.push_u16_be(segment.remote_port)
        && out.push_u32_be(segment.sequence)
        && out.push_u32_be(segment.acknowledgement)
        && out.push_u8(5 << 4)
        && out.push_u8(segment.flags)
        && out.push_u16_be(RECEIVE_WINDOW)
        && out.push_u16_be(0)
        && out.push_u16_be(0)
        && out.push(&segment.payload);
    if !ok {
        out.truncate(out.len() - start);
        return false;
    }
    let sum = checksum::pseudo_sum(source, segment.remote_ip, PROTOC_TCP, length as u16);
    let sum = checksum::accumulate(sum, &out.as_slice()[start..]);
    out.set_u16_be(start + 16, checksum::finish(sum))
}

/// What one received segment produced.
pub struct Reaction {
    /// Segments to transmit, in order.
    pub out: Vec<Outgoing>,
    /// True when the receive buffer grew, so a blocked reader can wake.
    pub delivered: bool,
}

pub struct Connection {
    pub state: State,
    pub local_ip: Ipv4,
    pub local_port: u16,
    pub remote_ip: Ipv4,
    pub remote_port: u16,
    iss: u32,
    snd_una: u32,
    snd_nxt: u32,
    snd_wnd: u16,
    rcv_nxt: u32,
    unacked: Vec<Outgoing>,
    out_of_order: Vec<(u32, Vec<u8>)>,
    rx: Vec<u8>,
    peer_fin: bool,
    rto_ms: u64,
    retries: u8,
    last_send_ms: u64,
    time_wait_until: u64,
    error: Option<Error>,
    delivered_bytes: u64,
}

impl Connection {
    pub fn new() -> Self {
        Connection {
            state: State::Closed,
            local_ip: [0; 4],
            local_port: 0,
            remote_ip: [0; 4],
            remote_port: 0,
            iss: 0,
            snd_una: 0,
            snd_nxt: 0,
            snd_wnd: 0,
            rcv_nxt: 0,
            unacked: Vec::new(),
            out_of_order: Vec::new(),
            rx: Vec::new(),
            peer_fin: false,
            rto_ms: RTO_MS,
            retries: 0,
            last_send_ms: 0,
            time_wait_until: 0,
            error: None,
            delivered_bytes: 0,
        }
    }

    pub fn snd_nxt(&self) -> u32 {
        self.snd_nxt
    }

    pub fn snd_una(&self) -> u32 {
        self.snd_una
    }

    pub fn rcv_nxt(&self) -> u32 {
        self.rcv_nxt
    }

    pub fn unacked_len(&self) -> usize {
        self.unacked.len()
    }

    pub fn retries(&self) -> u8 {
        self.retries
    }

    pub fn error(&self) -> Option<Error> {
        self.error
    }

    pub fn delivered_bytes(&self) -> u64 {
        self.delivered_bytes
    }

    pub fn buffered(&self) -> usize {
        self.rx.len()
    }

    pub fn peer_fin(&self) -> bool {
        self.peer_fin
    }

    /// Mark the connection refused after an ICMP port-unreachable for this
    /// endpoint. Nothing is transmitted; the peer already reported the failure.
    pub fn refuse(&mut self) {
        if self.state == State::SynSent || self.state == State::SynReceived {
            self.error = Some(Error::Refused);
        } else {
            self.error = Some(Error::Reset);
        }
        self.state = State::Closed;
        self.unacked.clear();
        self.out_of_order.clear();
    }

    /// Put the socket into LISTEN. No sequence numbers are chosen yet; each
    /// incoming SYN creates its own connection through [`Self::accept_syn`].
    pub fn listen(&mut self, local_ip: Ipv4, local_port: u16) {
        self.local_ip = local_ip;
        self.local_port = local_port;
        self.state = State::Listen;
        self.error = None;
    }

    /// Active open. `iss` is the initial sequence number chosen by the caller so
    /// that a test can make it deterministic.
    pub fn connect(&mut self, remote_ip: Ipv4, remote_port: u16, now: u64, iss: u32) -> Outgoing {
        self.state = State::SynSent;
        self.remote_ip = remote_ip;
        self.remote_port = remote_port;
        self.iss = iss;
        self.snd_una = iss;
        self.snd_nxt = iss.wrapping_add(1);
        self.snd_wnd = RECEIVE_WINDOW;
        self.rcv_nxt = 0;
        self.error = None;
        self.peer_fin = false;
        self.retries = 0;
        self.rto_ms = RTO_MS;
        self.last_send_ms = now;
        self.unacked.clear();
        let syn = Outgoing {
            local_port: self.local_port,
            remote_ip,
            remote_port,
            sequence: iss,
            acknowledgement: 0,
            flags: FLAG_SYN,
            payload: Vec::new(),
        };
        self.unacked.push(syn.clone());
        syn
    }

    /// Passive open: turn a LISTEN socket and one SYN into a child connection
    /// and the SYN-ACK that answers it. The listener keeps listening.
    pub fn accept_syn(&mut self, segment: &Segment, now: u64, iss: u32) -> Option<(Connection, Outgoing)> {
        if self.state != State::Listen {
            return None;
        }
        if segment.flags & (FLAG_SYN | FLAG_ACK | FLAG_RST) != FLAG_SYN {
            return None;
        }
        let mut child = Connection::new();
        child.local_ip = self.local_ip;
        child.local_port = self.local_port;
        child.remote_ip = segment.source_ip;
        child.remote_port = segment.source_port;
        child.iss = iss;
        child.snd_una = iss;
        child.snd_nxt = iss.wrapping_add(1);
        child.snd_wnd = segment.window;
        child.rcv_nxt = segment.sequence.wrapping_add(1);
        child.state = State::SynReceived;
        child.last_send_ms = now;
        let synack = Outgoing {
            local_port: child.local_port,
            remote_ip: child.remote_ip,
            remote_port: child.remote_port,
            sequence: iss,
            acknowledgement: child.rcv_nxt,
            flags: FLAG_SYN | FLAG_ACK,
            payload: Vec::new(),
        };
        child.unacked.push(synack.clone());
        Some((child, synack))
    }

    /// Build a reset that answers a segment which belongs to no connection.
    pub fn reset_for(segment: &Segment) -> Outgoing {
        let mut span = segment.payload.len() as u32;
        if segment.flags & FLAG_SYN != 0 {
            span = span.wrapping_add(1);
        }
        if segment.flags & FLAG_FIN != 0 {
            span = span.wrapping_add(1);
        }
        let acknowledged = segment.flags & FLAG_ACK != 0;
        Outgoing {
            local_port: segment.destination_port,
            remote_ip: segment.source_ip,
            remote_port: segment.source_port,
            // RFC 793: acknowledge with the peer's ACK when it sent one,
            // otherwise answer from sequence zero.
            sequence: if acknowledged { segment.acknowledgement } else { 0 },
            acknowledgement: segment.sequence.wrapping_add(span),
            flags: if acknowledged { FLAG_RST } else { FLAG_RST | FLAG_ACK },
            payload: Vec::new(),
        }
    }

    fn ack_acceptable(&self, acknowledgement: u32) -> bool {
        acknowledgement == self.snd_una
            || (seq_lt(self.snd_una, acknowledgement) && seq_le(acknowledgement, self.snd_nxt))
    }

    fn ack_segment(&self) -> Outgoing {
        Outgoing {
            local_port: self.local_port,
            remote_ip: self.remote_ip,
            remote_port: self.remote_port,
            sequence: self.snd_nxt,
            acknowledgement: self.rcv_nxt,
            flags: FLAG_ACK,
            payload: Vec::new(),
        }
    }

    fn append(&mut self, bytes: &[u8]) {
        let room = RX_CAPACITY.saturating_sub(self.rx.len());
        let take = room.min(bytes.len());
        self.rx.extend_from_slice(&bytes[..take]);
        self.delivered_bytes += take as u64;
    }

    fn hold_out_of_order(&mut self, sequence: u32, payload: &[u8]) {
        if self.out_of_order.len() >= MAX_OUT_OF_ORDER {
            return;
        }
        if payload.len() > MSS {
            return;
        }
        for held in &self.out_of_order {
            if held.0 == sequence {
                return;
            }
        }
        self.out_of_order.push((sequence, payload.to_vec()));
    }

    /// Move held segments into the receive buffer while they are contiguous.
    fn drain_out_of_order(&mut self, reaction: &mut Reaction) {
        loop {
            let Some(index) = self
                .out_of_order
                .iter()
                .position(|held| held.0 == self.rcv_nxt)
            else {
                return;
            };
            let (sequence, payload) = self.out_of_order.remove(index);
            let _ = sequence;
            self.append(&payload);
            self.rcv_nxt = self.rcv_nxt.wrapping_add(payload.len() as u32);
            reaction.delivered = true;
        }
    }

    /// Apply one received segment. The peer's numbers are trusted only as far as
    /// the checks below allow; everything else is answered with an ACK so the
    /// connection can recover instead of wedging.
    pub fn on_segment(&mut self, segment: &Segment, now: u64) -> Reaction {
        let mut reaction = Reaction {
            out: Vec::new(),
            delivered: false,
        };
        if self.state == State::Closed || self.state == State::Listen {
            return reaction;
        }

        if segment.flags & FLAG_RST != 0 {
            // A reset ends the connection from any state. Before the handshake
            // finished it means the port is closed, which is the error the
            // caller reports instead of waiting for a timeout.
            self.error = Some(if self.state == State::SynSent {
                Error::Refused
            } else {
                Error::Reset
            });
            self.state = State::Closed;
            self.unacked.clear();
            self.out_of_order.clear();
            return reaction;
        }

        // The handshake states have their own sequence rules; handling them
        // before the general ACK path keeps a stray ACK from moving snd_una.
        if self.state == State::SynSent || self.state == State::SynReceived {
            if self.state == State::SynSent
                && segment.flags & (FLAG_SYN | FLAG_ACK) == (FLAG_SYN | FLAG_ACK)
                && self.ack_acceptable(segment.acknowledgement)
            {
                self.rcv_nxt = segment.sequence.wrapping_add(1);
                self.snd_una = segment.acknowledgement;
                self.snd_wnd = segment.window;
                self.unacked.retain(|out| !ack_covers(self.snd_una, out));
                self.retries = 0;
                self.rto_ms = RTO_MS;
                self.state = State::Established;
                reaction.out.push(self.ack_segment());
            } else if self.state == State::SynReceived
                && segment.flags & FLAG_ACK != 0
                && self.ack_acceptable(segment.acknowledgement)
            {
                // The third handshake segment: our SYN-ACK is acknowledged.
                self.snd_una = segment.acknowledgement;
                self.snd_wnd = segment.window;
                self.unacked.retain(|out| !ack_covers(self.snd_una, out));
                self.retries = 0;
                self.rto_ms = RTO_MS;
                self.state = State::Established;
            }
            return reaction;
        }

        if segment.flags & FLAG_ACK != 0 && self.ack_acceptable(segment.acknowledgement) {
            self.snd_una = segment.acknowledgement;
            self.snd_wnd = segment.window;
            self.unacked.retain(|out| !ack_covers(segment.acknowledgement, out));
            if self.unacked.is_empty() {
                self.retries = 0;
                self.rto_ms = RTO_MS;
            }
            match self.state {
                State::FinWait1 => {
                    self.state = if self.peer_fin { State::TimeWait } else { State::FinWait2 };
                    if self.state == State::TimeWait {
                        self.time_wait_until = now.saturating_add(TIME_WAIT_MS);
                    }
                }
                State::Closing => {
                    self.state = State::TimeWait;
                    self.time_wait_until = now.saturating_add(TIME_WAIT_MS);
                }
                State::LastAck => self.state = State::Closed,
                _ => {}
            }
        }

        if !segment.payload.is_empty() {
            if segment.sequence == self.rcv_nxt {
                self.append(segment.payload);
                self.rcv_nxt = self.rcv_nxt.wrapping_add(segment.payload.len() as u32);
                reaction.delivered = true;
                self.drain_out_of_order(&mut reaction);
                reaction.out.push(self.ack_segment());
            } else if seq_lt(segment.sequence, self.rcv_nxt) {
                // Overlapping retransmission: keep only the bytes past the
                // in-order point and acknowledge again.
                let already = self.rcv_nxt.wrapping_sub(segment.sequence) as usize;
                if already < segment.payload.len() {
                    self.append(&segment.payload[already..]);
                    self.rcv_nxt = self
                        .rcv_nxt
                        .wrapping_add((segment.payload.len() - already) as u32);
                    reaction.delivered = true;
                    self.drain_out_of_order(&mut reaction);
                }
                reaction.out.push(self.ack_segment());
            } else {
                self.hold_out_of_order(segment.sequence, segment.payload);
                reaction.out.push(self.ack_segment());
            }
        }

        if segment.flags & FLAG_FIN != 0 {
            let fin_point = segment
                .sequence
                .wrapping_add(segment.payload.len() as u32);
            if fin_point == self.rcv_nxt {
                self.rcv_nxt = self.rcv_nxt.wrapping_add(1);
                self.peer_fin = true;
                reaction.out.push(self.ack_segment());
                match self.state {
                    State::Established => self.state = State::CloseWait,
                    State::FinWait1 => self.state = State::Closing,
                    State::FinWait2 => {
                        self.state = State::TimeWait;
                        self.time_wait_until = now.saturating_add(TIME_WAIT_MS);
                    }
                    _ => {}
                }
            } else {
                // FIN arrives ahead of the gap; acknowledge the in-order point
                // and let the peer retransmit after the missing data.
                reaction.out.push(self.ack_segment());
            }
        }

        if segment.flags & FLAG_URG != 0 {
            // Urgent data is parsed but not acted on; the pointer is ignored.
        }

        reaction
    }

    /// Queue application data. Returns the segments that must be transmitted.
    /// A full unacked queue stops the call early; the caller sends the rest.
    pub fn write(&mut self, data: &[u8], now: u64) -> Vec<Outgoing> {
        let mut out = Vec::new();
        if self.state != State::Established && self.state != State::CloseWait {
            return out;
        }
        let mut offset = 0usize;
        while offset < data.len() {
            if self.unacked.len() >= MAX_UNACKED {
                break;
            }
            let window = if self.snd_wnd == 0 {
                0
            } else {
                self.snd_wnd as usize
            };
            if window == 0 {
                break;
            }
            let queued: usize = self.unacked.iter().map(|segment| segment.payload.len()).sum();
            let usable = window.saturating_sub(queued);
            if usable == 0 {
                break;
            }
            let take = (data.len() - offset).min(MSS).min(usable);
            let last = offset + take == data.len();
            let segment = Outgoing {
                local_port: self.local_port,
                remote_ip: self.remote_ip,
                remote_port: self.remote_port,
                sequence: self.snd_nxt,
                acknowledgement: self.rcv_nxt,
                flags: if last { FLAG_ACK | FLAG_PSH } else { FLAG_ACK },
                payload: data[offset..offset + take].to_vec(),
            };
            self.snd_nxt = self.snd_nxt.wrapping_add(take as u32);
            self.unacked.push(segment.clone());
            out.push(segment);
            offset += take;
        }
        if !out.is_empty() {
            self.last_send_ms = now;
        }
        out
    }

    /// Close our side. Returns the FIN to transmit, if this state sends one.
    pub fn close(&mut self, now: u64) -> Vec<Outgoing> {
        let mut out = Vec::new();
        match self.state {
            State::Established => {
                out.push(self.fin_segment());
                self.state = State::FinWait1;
                self.last_send_ms = now;
            }
            State::CloseWait => {
                out.push(self.fin_segment());
                self.state = State::LastAck;
                self.last_send_ms = now;
            }
            State::SynSent | State::SynReceived | State::Listen => {
                self.state = State::Closed;
                self.unacked.clear();
            }
            State::TimeWait => {
                self.state = State::Closed;
            }
            // FIN-WAIT-1, FIN-WAIT-2, CLOSING and LAST-ACK already sent a FIN.
            _ => {}
        }
        out
    }

    fn fin_segment(&mut self) -> Outgoing {
        let fin = Outgoing {
            local_port: self.local_port,
            remote_ip: self.remote_ip,
            remote_port: self.remote_port,
            sequence: self.snd_nxt,
            acknowledgement: self.rcv_nxt,
            flags: FLAG_FIN | FLAG_ACK,
            payload: Vec::new(),
        };
        self.snd_nxt = self.snd_nxt.wrapping_add(1);
        self.unacked.push(fin.clone());
        fin
    }

    /// Timer work: retransmit the oldest unacknowledged segment, or end the
    /// connection when the retry limit is reached. Also ends TIME_WAIT.
    pub fn poll(&mut self, now: u64) -> Option<Outgoing> {
        if self.state == State::TimeWait {
            if now >= self.time_wait_until {
                self.state = State::Closed;
                self.rx.clear();
            }
            return None;
        }
        if self.unacked.is_empty() {
            return None;
        }
        if now.saturating_sub(self.last_send_ms) < self.rto_ms {
            return None;
        }
        self.retries = self.retries.saturating_add(1);
        if self.retries > MAX_RETRIES {
            self.error = Some(Error::Timeout);
            self.state = State::Closed;
            self.unacked.clear();
            return None;
        }
        self.last_send_ms = now;
        self.rto_ms = (self.rto_ms * 2).min(RTO_MAX_MS);
        Some(self.unacked[0].clone())
    }

    /// Move received bytes out. Returns how many were copied.
    pub fn try_read(&mut self, buffer: &mut [u8]) -> usize {
        let count = buffer.len().min(self.rx.len());
        buffer[..count].copy_from_slice(&self.rx[..count]);
        self.rx.drain(..count);
        count
    }
}

/// True when `acknowledgement` covers every sequence number the segment uses.
fn ack_covers(acknowledgement: u32, segment: &Outgoing) -> bool {
    seq_le(segment.end(), acknowledgement)
}
