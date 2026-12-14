//! ANGEL NET ICMP — echo request and echo reply only.
//!
//! The parser accepts the two echo types and verifies the ICMP checksum over the
//! whole message. A reply is built by copying the request's identifier, sequence
//! and payload, then recalculating the checksum; the payload length is taken from
//! the checked request slice, never from a field.

use super::ipv4::checksum;
use super::packet::Packet;

pub const ECHO_REPLY: u8 = 0;
pub const ECHO_REQUEST: u8 = 8;
pub const HEADER_LEN: usize = 8;

#[derive(Clone, Copy)]
pub struct Echo {
    pub kind: u8,
    pub identifier: u16,
    pub sequence: u16,
    pub payload_len: usize,
}

/// Parse an echo message. Checksum covers the bytes handed in, which the caller
/// took from the IPv4 payload-length field, so trailing Ethernet padding cannot
/// break the check.
pub fn parse(bytes: &[u8]) -> Result<Echo, &'static str> {
    if bytes.len() < HEADER_LEN {
        return Err("icmp message shorter than the 8-byte header");
    }
    let kind = bytes[0];
    if kind != ECHO_REQUEST && kind != ECHO_REPLY {
        return Err("icmp type is not echo request or echo reply");
    }
    if bytes[1] != 0 {
        return Err("icmp echo code is not zero");
    }
    if checksum(bytes) != 0 {
        return Err("icmp checksum mismatch");
    }
    Ok(Echo {
        kind,
        identifier: u16::from_be_bytes([bytes[4], bytes[5]]),
        sequence: u16::from_be_bytes([bytes[6], bytes[7]]),
        payload_len: bytes.len() - HEADER_LEN,
    })
}

/// Append a fresh echo request with `payload` and a valid checksum.
pub fn write_request(
    out: &mut Packet,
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
    let checksum = checksum(&out.as_slice()[start..]);
    out.set_u16_be(start + 2, checksum)
}

/// Append an echo reply for a request that already passed [`parse`].
pub fn write_reply(out: &mut Packet, request: &[u8]) -> bool {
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
    let checksum = checksum(&out.as_slice()[start..]);
    out.set_u16_be(start + 2, checksum)
}
