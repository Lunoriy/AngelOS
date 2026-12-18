//! ANGEL NET ICMPv6 — echo, Parameter Problem and the checksum wrapper.
//!
//! Every ICMPv6 message is checksummed over the IPv6 pseudo header. Echo and
//! Parameter Problem are built here; Neighbor Discovery messages (types 133-136)
//! live in [`super::ndp`] and use [`finish_checksum`] for the same calculation.

use super::ipv6::{self, Ipv6};
use super::packet::Packet;

pub const HEADER_LEN: usize = 8;

pub const DEST_UNREACH: u8 = 1;
pub const PACKET_TOO_BIG: u8 = 2;
pub const TIME_EXCEEDED: u8 = 3;
pub const PARAMETER_PROBLEM: u8 = 4;
pub const PARAM_PROBLEM_UNRECOGNIZED_NEXT_HEADER: u8 = 1;

pub const ECHO_REQUEST: u8 = 128;
pub const ECHO_REPLY: u8 = 129;

/// RFC 4443: an ICMPv6 error carries as much of the invoking packet as fits
/// without making the IPv6 packet exceed the 1280-byte minimum MTU.
pub const ERROR_INVOKING_MAX: usize = 1280 - ipv6::HEADER_LEN - HEADER_LEN;

#[derive(Clone, Copy)]
pub struct Echo {
    pub kind: u8,
    pub identifier: u16,
    pub sequence: u16,
    pub payload_len: usize,
}

pub fn checksum_ok(source: Ipv6, destination: Ipv6, message: &[u8]) -> bool {
    ipv6::verify_upper_checksum(&source, &destination, ipv6::NEXT_HEADER_ICMPV6, message)
}

/// Write the checksum at `start + 2` over the message that begins at `start`.
pub fn finish_checksum(
    out: &mut Packet,
    source: Ipv6,
    destination: Ipv6,
    start: usize,
) -> bool {
    let sum = ipv6::upper_checksum(
        &source,
        &destination,
        ipv6::NEXT_HEADER_ICMPV6,
        &out.as_slice()[start..],
    );
    out.set_u16_be(start + 2, sum)
}

/// Parse an echo request or reply. The caller took `bytes` from the IPv6
/// payload length, so Ethernet padding is not covered.
pub fn parse_echo(source: Ipv6, destination: Ipv6, bytes: &[u8]) -> Result<Echo, &'static str> {
    if bytes.len() < HEADER_LEN {
        return Err("icmpv6 message shorter than the 8-byte header");
    }
    let kind = bytes[0];
    if kind != ECHO_REQUEST && kind != ECHO_REPLY {
        return Err("icmpv6 type is not echo request or echo reply");
    }
    if bytes[1] != 0 {
        return Err("icmpv6 echo code is not zero");
    }
    if !checksum_ok(source, destination, bytes) {
        return Err("icmpv6 checksum mismatch");
    }
    Ok(Echo {
        kind,
        identifier: u16::from_be_bytes([bytes[4], bytes[5]]),
        sequence: u16::from_be_bytes([bytes[6], bytes[7]]),
        payload_len: bytes.len() - HEADER_LEN,
    })
}

pub fn write_echo_request(
    out: &mut Packet,
    source: Ipv6,
    destination: Ipv6,
    identifier: u16,
    sequence: u16,
    payload: &[u8],
) -> bool {
    let start = out.len();
    let ok = out.push_u8(ECHO_REQUEST)
        && out.push_u8(0)
        && out.push_u16_be(0)
        && out.push_u16_be(identifier)
        && out.push_u16_be(sequence)
        && out.push(payload);
    if !ok {
        out.truncate(out.len() - start);
        return false;
    }
    finish_checksum(out, source, destination, start)
}

/// Append an echo reply for a request that already passed [`parse_echo`].
pub fn write_echo_reply(
    out: &mut Packet,
    source: Ipv6,
    destination: Ipv6,
    request: &[u8],
) -> bool {
    if request.len() < HEADER_LEN {
        return false;
    }
    let start = out.len();
    let ok = out.push_u8(ECHO_REPLY)
        && out.push_u8(0)
        && out.push_u16_be(0)
        && out.push(&request[4..]);
    if !ok {
        out.truncate(out.len() - start);
        return false;
    }
    finish_checksum(out, source, destination, start)
}

pub fn parameter_problem_len(invoking_len: usize) -> usize {
    HEADER_LEN + invoking_len.min(ERROR_INVOKING_MAX)
}

/// Append Parameter Problem with a 32-bit pointer and the start of the invoking
/// packet. Used for an unrecognised next header (code 1).
pub fn write_parameter_problem(
    out: &mut Packet,
    source: Ipv6,
    destination: Ipv6,
    code: u8,
    pointer: u32,
    invoking: &[u8],
) -> bool {
    let take = invoking.len().min(ERROR_INVOKING_MAX);
    let start = out.len();
    let ok = out.push_u8(PARAMETER_PROBLEM)
        && out.push_u8(code)
        && out.push_u16_be(0)
        && out.push_u32_be(pointer)
        && out.push(&invoking[..take]);
    if !ok {
        out.truncate(out.len() - start);
        return false;
    }
    finish_checksum(out, source, destination, start)
}
