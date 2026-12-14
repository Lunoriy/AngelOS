//! ANGEL NET UDP — user datagrams, checksums and port demultiplexing helpers.
//!
//! A datagram is parsed only after its numbers agree: the length field must
//! cover the 8-byte header and may not point past the bytes that the IPv4 layer
//! handed in, and the checksum is verified over a pseudo header that includes
//! both addresses. IPv4 allows a sender to leave the checksum at zero, which
//! means "not computed"; that is accepted and counted, never treated as a
//! mismatch. Any other wrong checksum is a dropped datagram.
//!
//! Demultiplexing lives in [`super::socket`]; this module only builds, parses
//! and checks one datagram.

use super::checksum;
use super::ipv4::{self, Ipv4};
use super::packet::Packet;

pub const HEADER_LEN: usize = 8;
pub const PROTOC_UDP: u8 = 17;
/// Largest payload that fits the 1500-byte IPv4 MTU below a UDP header.
pub const PAYLOAD_MAX: usize = ipv4::PAYLOAD_MAX - HEADER_LEN;

#[derive(Clone, Copy)]
pub struct Datagram {
    pub source_port: u16,
    pub destination_port: u16,
    pub length: u16,
    pub checksum: u16,
    pub payload_len: usize,
    /// True when the sender left the checksum at zero, which IPv4 permits.
    pub unchecked: bool,
}

/// Checksum over the pseudo header and the datagram. The checksum field inside
/// `datagram` must already be zero.
pub fn checksum(source: Ipv4, destination: Ipv4, datagram: &[u8]) -> u16 {
    let sum = checksum::pseudo_sum(source, destination, PROTOC_UDP, datagram.len() as u16);
    checksum::finish(checksum::accumulate(sum, datagram))
}

/// Parse one datagram that arrived in an IPv4 packet from `source` to
/// `destination`. Trailing link-layer padding is not handed in by the IPv4
/// layer, so the checksum covers exactly the UDP message.
pub fn parse(source: Ipv4, destination: Ipv4, bytes: &[u8]) -> Result<Datagram, &'static str> {
    if bytes.len() < HEADER_LEN {
        return Err("udp datagram shorter than the 8-byte header");
    }
    let length = u16::from_be_bytes([bytes[4], bytes[5]]);
    if (length as usize) < HEADER_LEN {
        return Err("udp length field is below the header size");
    }
    if length as usize > bytes.len() {
        return Err("udp length field exceeds the received bytes");
    }
    let message = &bytes[..length as usize];
    let field = u16::from_be_bytes([bytes[6], bytes[7]]);
    if field == 0 {
        // RFC 768: zero means the sender did not compute a checksum. IPv4
        // allows this; the datagram is delivered and the caller can count it.
        return Ok(Datagram {
            source_port: u16::from_be_bytes([bytes[0], bytes[1]]),
            destination_port: u16::from_be_bytes([bytes[2], bytes[3]]),
            length,
            checksum: field,
            payload_len: length as usize - HEADER_LEN,
            unchecked: true,
        });
    }
    // A correct checksum over the whole message is zero when it is verified the
    // same way it was produced.
    if self::checksum(source, destination, message) != 0 {
        return Err("udp checksum mismatch");
    }
    Ok(Datagram {
        source_port: u16::from_be_bytes([bytes[0], bytes[1]]),
        destination_port: u16::from_be_bytes([bytes[2], bytes[3]]),
        length,
        checksum: field,
        payload_len: length as usize - HEADER_LEN,
        unchecked: false,
    })
}

/// Append a datagram with a computed checksum. A checksum that comes out as
/// zero is transmitted as `0xFFFF`, the documented way to keep zero meaning
/// "not computed" (RFC 768).
pub fn write(
    out: &mut Packet,
    source: Ipv4,
    destination: Ipv4,
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> bool {
    if payload.len() > PAYLOAD_MAX {
        return false;
    }
    let length = HEADER_LEN + payload.len();
    let start = out.len();
    let ok = out.push_u16_be(source_port)
        && out.push_u16_be(destination_port)
        && out.push_u16_be(length as u16)
        && out.push_u16_be(0)
        && out.push(payload);
    if !ok {
        out.truncate(out.len() - start);
        return false;
    }
    let mut sum = checksum(source, destination, &out.as_slice()[start..]);
    if sum == 0 {
        sum = 0xFFFF;
    }
    out.set_u16_be(start + 6, sum)
}
