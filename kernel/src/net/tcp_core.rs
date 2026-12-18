//! Pure TCP segment codec and connection state core for the Linux socket layer.
//!
//! This file has no kernel dependencies beyond errno constants, so the host
//! tests in `tests/linux_syscall_part4.rs` compile it directly. It implements
//! the TCP header (no options), the pseudo-header checksum and the state
//! transitions used by `net/socket.rs`: Created -> Bound -> Listening or
//! SynSent -> Established, plus SynReceived -> Established and RST/FIN handling.

use crate::linux_syscall::{ECONNREFUSED, ECONNRESET, EINVAL};

pub const PROTO_TCP: u8 = 6;
pub const HEADER_LEN: usize = 20;
pub const MAX_PAYLOAD: usize = 1480 - HEADER_LEN;
/// IPv6 takes a 40-byte header from the same 1500-byte MTU.
pub const MAX_PAYLOAD_V6: usize = 1500 - 40 - HEADER_LEN;
pub const DEFAULT_WINDOW: u16 = 64240;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    V4,
    V6,
}

pub const FLAG_FIN: u8 = 0x01;
pub const FLAG_SYN: u8 = 0x02;
pub const FLAG_RST: u8 = 0x04;
pub const FLAG_PSH: u8 = 0x08;
pub const FLAG_ACK: u8 = 0x10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Closed,
    Created,
    Bound,
    Listening,
    SynSent,
    SynReceived,
    Established,
    CloseWait,
}

#[derive(Clone, Copy)]
pub struct Segment<'a> {
    pub source_port: u16,
    pub destination_port: u16,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u8,
    pub window: u16,
    pub payload: &'a [u8],
}

fn be16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn be32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// One's-complement sum over the pseudo header and a TCP segment.
fn checksum_sum(source: [u8; 4], destination: [u8; 4], segment: &[u8]) -> u32 {
    let mut sum = 0u32;
    sum += u16::from_be_bytes([source[0], source[1]]) as u32;
    sum += u16::from_be_bytes([source[2], source[3]]) as u32;
    sum += u16::from_be_bytes([destination[0], destination[1]]) as u32;
    sum += u16::from_be_bytes([destination[2], destination[3]]) as u32;
    sum += PROTO_TCP as u32;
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
    sum
}

pub fn checksum(source: [u8; 4], destination: [u8; 4], segment: &[u8]) -> u16 {
    !(checksum_sum(source, destination, segment) as u16)
}

pub fn verify_checksum(source: [u8; 4], destination: [u8; 4], segment: &[u8]) -> bool {
    checksum_sum(source, destination, segment) == 0xFFFF
}

fn add_bytes(mut sum: u32, bytes: &[u8]) -> u32 {
    let mut index = 0usize;
    while index + 1 < bytes.len() {
        sum += u16::from_be_bytes([bytes[index], bytes[index + 1]]) as u32;
        index += 2;
    }
    if index < bytes.len() {
        sum += (bytes[index] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    sum
}

/// One's-complement sum over the IPv6 pseudo header and a TCP segment. The
/// upper-layer length is 32 bits wide here, as RFC 8200 requires.
fn checksum_sum_v6(source: [u8; 16], destination: [u8; 16], segment: &[u8]) -> u32 {
    let mut sum = add_bytes(0, &source);
    sum = add_bytes(sum, &destination);
    let length = segment.len() as u32;
    sum += length >> 16;
    sum += length & 0xFFFF;
    sum += PROTO_TCP as u32;
    add_bytes(sum, segment)
}

pub fn checksum_v6(source: [u8; 16], destination: [u8; 16], segment: &[u8]) -> u16 {
    !(checksum_sum_v6(source, destination, segment) as u16)
}

pub fn verify_checksum_v6(source: [u8; 16], destination: [u8; 16], segment: &[u8]) -> bool {
    checksum_sum_v6(source, destination, segment) == 0xFFFF
}

/// Parse a TCP header from a received IPv4 payload. Options are skipped.
pub fn parse_segment(bytes: &[u8]) -> Option<Segment<'_>> {
    if bytes.len() < HEADER_LEN {
        return None;
    }
    let data_offset = ((bytes[12] >> 4) as usize) * 4;
    if data_offset < HEADER_LEN || data_offset > bytes.len() {
        return None;
    }
    Some(Segment {
        source_port: be16(bytes, 0),
        destination_port: be16(bytes, 2),
        sequence: be32(bytes, 4),
        acknowledgement: be32(bytes, 8),
        flags: bytes[13],
        window: be16(bytes, 14),
        payload: &bytes[data_offset..],
    })
}

fn write_header(
    out: &mut [u8],
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    window: u16,
    payload: &[u8],
) -> Option<usize> {
    let length = HEADER_LEN + payload.len();
    if out.len() < length {
        return None;
    }
    out[0..2].copy_from_slice(&source_port.to_be_bytes());
    out[2..4].copy_from_slice(&destination_port.to_be_bytes());
    out[4..8].copy_from_slice(&sequence.to_be_bytes());
    out[8..12].copy_from_slice(&acknowledgement.to_be_bytes());
    out[12] = 5 << 4;
    out[13] = flags;
    out[14..16].copy_from_slice(&window.to_be_bytes());
    out[16..18].copy_from_slice(&0u16.to_be_bytes());
    out[18..20].copy_from_slice(&0u16.to_be_bytes());
    out[20..length].copy_from_slice(payload);
    Some(length)
}

/// Build one TCP segment with a 20-byte header and IPv4 checksum into `out`.
/// Returns the segment length, or `None` when the buffer is too small or the
/// payload exceeds the Ethernet MTU budget.
pub fn build_segment(
    out: &mut [u8],
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    window: u16,
    payload: &[u8],
    source: [u8; 4],
    destination: [u8; 4],
) -> Option<usize> {
    if payload.len() > MAX_PAYLOAD {
        return None;
    }
    let length = write_header(
        out,
        source_port,
        destination_port,
        sequence,
        acknowledgement,
        flags,
        window,
        payload,
    )?;
    let value = checksum(source, destination, &out[..length]);
    out[16..18].copy_from_slice(&value.to_be_bytes());
    Some(length)
}

/// Build one TCP segment with the IPv6 pseudo-header checksum. The IPv6 header
/// reserves 40 bytes of the MTU, so the payload limit is smaller than IPv4's.
pub fn build_segment_v6(
    out: &mut [u8],
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    window: u16,
    payload: &[u8],
    source: [u8; 16],
    destination: [u8; 16],
) -> Option<usize> {
    if payload.len() > MAX_PAYLOAD_V6 {
        return None;
    }
    let length = write_header(
        out,
        source_port,
        destination_port,
        sequence,
        acknowledgement,
        flags,
        window,
        payload,
    )?;
    let value = checksum_v6(source, destination, &out[..length]);
    out[16..18].copy_from_slice(&value.to_be_bytes());
    Some(length)
}

/// Per-socket TCP state and sequence numbers. Sequence arithmetic wraps with
/// the TCP modulo-2^32 rules and uses `wrapping_add`.
#[derive(Clone, Copy, Debug)]
pub struct SocketCore {
    pub state: State,
    pub family: Family,
    pub local_ip: [u8; 4],
    pub local_ip6: [u8; 16],
    pub local_port: u16,
    pub remote_ip: [u8; 4],
    pub remote_ip6: [u8; 16],
    pub remote_port: u16,
    /// Next sequence number to send. Before the handshake this is the ISN.
    pub send_seq: u32,
    /// Next sequence number expected from the peer.
    pub recv_seq: u32,
    pub peer_window: u16,
    pub error: Option<i64>,
    /// True once a SynReceived connection has completed its handshake.
    pub accepted_ready: bool,
}

impl SocketCore {
    pub const fn new() -> Self {
        Self {
            state: State::Created,
            family: Family::V4,
            local_ip: [0, 0, 0, 0],
            local_ip6: [0; 16],
            local_port: 0,
            remote_ip: [0, 0, 0, 0],
            remote_ip6: [0; 16],
            remote_port: 0,
            send_seq: 0,
            recv_seq: 0,
            peer_window: DEFAULT_WINDOW,
            error: None,
            accepted_ready: false,
        }
    }

    pub const fn new_v6() -> Self {
        Self {
            state: State::Created,
            family: Family::V6,
            local_ip: [0, 0, 0, 0],
            local_ip6: [0; 16],
            local_port: 0,
            remote_ip: [0, 0, 0, 0],
            remote_ip6: [0; 16],
            remote_port: 0,
            send_seq: 0,
            recv_seq: 0,
            peer_window: DEFAULT_WINDOW,
            error: None,
            accepted_ready: false,
        }
    }

    pub fn bind(&mut self, ip: [u8; 4], port: u16) -> Result<(), i64> {
        if self.family != Family::V4 || self.state != State::Created {
            return Err(EINVAL);
        }
        self.local_ip = ip;
        self.local_port = port;
        self.state = State::Bound;
        Ok(())
    }

    pub fn bind_v6(&mut self, ip: [u8; 16], port: u16) -> Result<(), i64> {
        if self.family != Family::V6 || self.state != State::Created {
            return Err(EINVAL);
        }
        self.local_ip6 = ip;
        self.local_port = port;
        self.state = State::Bound;
        Ok(())
    }

    pub fn listen(&mut self) -> Result<(), i64> {
        if self.state != State::Created && self.state != State::Bound {
            return Err(EINVAL);
        }
        self.state = State::Listening;
        Ok(())
    }

    pub fn set_local_port(&mut self, ip: [u8; 4], port: u16) {
        if self.family == Family::V4 {
            self.local_ip = ip;
            self.local_port = port;
        }
    }

    pub fn set_local_port_v6(&mut self, ip: [u8; 16], port: u16) {
        if self.family == Family::V6 {
            self.local_ip6 = ip;
            self.local_port = port;
        }
    }

    /// Start an active open. The local port must already be chosen.
    pub fn connect(
        &mut self,
        remote_ip: [u8; 4],
        remote_port: u16,
        initial_sequence: u32,
    ) -> Result<(), i64> {
        if self.family != Family::V4 {
            return Err(EINVAL);
        }
        if self.state == State::Listening || self.state == State::SynReceived {
            return Err(EINVAL);
        }
        if self.state == State::Established || self.state == State::SynSent {
            return Ok(());
        }
        if self.state != State::Created && self.state != State::Bound {
            return Err(EINVAL);
        }
        self.remote_ip = remote_ip;
        self.remote_port = remote_port;
        self.send_seq = initial_sequence;
        self.recv_seq = 0;
        self.error = None;
        self.state = State::SynSent;
        Ok(())
    }

    /// Start an active IPv6 open. An IPv4 socket refuses the call and an IPv6
    /// socket refuses the IPv4 `connect`, so families never mix.
    pub fn connect_v6(
        &mut self,
        remote_ip: [u8; 16],
        remote_port: u16,
        initial_sequence: u32,
    ) -> Result<(), i64> {
        if self.family != Family::V6 {
            return Err(EINVAL);
        }
        if self.state == State::Listening || self.state == State::SynReceived {
            return Err(EINVAL);
        }
        if self.state == State::Established || self.state == State::SynSent {
            return Ok(());
        }
        if self.state != State::Created && self.state != State::Bound {
            return Err(EINVAL);
        }
        self.remote_ip6 = remote_ip;
        self.remote_port = remote_port;
        self.send_seq = initial_sequence;
        self.recv_seq = 0;
        self.error = None;
        self.state = State::SynSent;
        Ok(())
    }

    /// Build the passive-open child state for a SYN received on a listener.
    pub fn child_for_syn(
        local_ip: [u8; 4],
        local_port: u16,
        remote_ip: [u8; 4],
        remote_port: u16,
        peer_sequence: u32,
        initial_sequence: u32,
    ) -> Self {
        Self {
            state: State::SynReceived,
            family: Family::V4,
            local_ip,
            local_ip6: [0; 16],
            local_port,
            remote_ip,
            remote_ip6: [0; 16],
            remote_port,
            send_seq: initial_sequence,
            recv_seq: peer_sequence.wrapping_add(1),
            peer_window: DEFAULT_WINDOW,
            error: None,
            accepted_ready: false,
        }
    }

    /// Build the passive-open child state for an IPv6 SYN on a listener.
    pub fn child_for_syn_v6(
        local_ip: [u8; 16],
        local_port: u16,
        remote_ip: [u8; 16],
        remote_port: u16,
        peer_sequence: u32,
        initial_sequence: u32,
    ) -> Self {
        Self {
            state: State::SynReceived,
            family: Family::V6,
            local_ip: [0, 0, 0, 0],
            local_ip6: local_ip,
            local_port,
            remote_ip: [0, 0, 0, 0],
            remote_ip6: remote_ip,
            remote_port,
            send_seq: initial_sequence,
            recv_seq: peer_sequence.wrapping_add(1),
            peer_window: DEFAULT_WINDOW,
            error: None,
            accepted_ready: false,
        }
    }

    /// Consume a SYN-ACK for an active open. Returns true when the connection
    /// moved from SynSent to Established.
    pub fn on_synack(&mut self, sequence: u32, acknowledgement: u32, window: u16) -> bool {
        if self.state != State::SynSent || acknowledgement != self.send_seq.wrapping_add(1) {
            return false;
        }
        self.send_seq = self.send_seq.wrapping_add(1);
        self.recv_seq = sequence.wrapping_add(1);
        self.peer_window = window;
        self.state = State::Established;
        true
    }

    /// Consume the final ACK for a passive open. Returns true when the child
    /// became accepted-ready.
    pub fn on_ack(&mut self, acknowledgement: u32) -> bool {
        if self.state != State::SynReceived {
            return false;
        }
        if acknowledgement != self.send_seq.wrapping_add(1) {
            return false;
        }
        self.send_seq = acknowledgement;
        self.state = State::Established;
        self.accepted_ready = true;
        true
    }

    /// Accept in-order payload. Out-of-order or duplicate payload is rejected.
    pub fn on_data(&mut self, sequence: u32, length: usize) -> bool {
        if !matches!(self.state, State::Established | State::CloseWait) {
            return false;
        }
        if sequence != self.recv_seq {
            return false;
        }
        self.recv_seq = self.recv_seq.wrapping_add(length as u32);
        true
    }

    /// Accept an in-order FIN. Returns true when the peer close was consumed.
    pub fn on_fin(&mut self, sequence: u32) -> bool {
        if !matches!(self.state, State::Established | State::CloseWait) {
            return false;
        }
        if sequence != self.recv_seq {
            return false;
        }
        self.recv_seq = self.recv_seq.wrapping_add(1);
        self.state = State::CloseWait;
        true
    }

    pub fn on_rst(&mut self) {
        self.error = Some(if self.state == State::SynSent {
            ECONNREFUSED
        } else {
            ECONNRESET
        });
        self.state = State::Closed;
        self.accepted_ready = false;
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.state, State::Established | State::CloseWait)
    }
}
