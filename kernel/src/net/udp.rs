//! ANGEL NET UDP — datagram framing over IPv4 and IPv6.
//!
//! The surface is small: builders that append a datagram to a packet and
//! parsers that validate a received one. Ports are matched by the caller; this
//! file has no table of sockets.
//!
//! The checksum covers a pseudo header built from the addresses. IPv4 carries
//! 32-bit addresses and a 16-bit length; IPv6 carries 128-bit addresses and a
//! 32-bit upper-layer length, and a zero checksum is refused there. The two
//! entry points are separate, so a v4 address list cannot be parsed as v6.

use super::ipv4::{self, Ipv4};
use super::ipv6::{self, Ipv6};
use super::packet::Packet;

pub const HEADER_LEN: usize = 8;
/// Largest length a 16-bit field can describe.
const MAX_LENGTH: usize = 0xFFFF;

#[derive(Clone, Copy)]
pub struct Datagram {
    pub source_port: u16,
    pub destination_port: u16,
    pub length: u16,
    pub payload_len: usize,
}

fn be16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

/// One's-complement sum of a byte string, folded so the accumulator stays small.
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

fn fold(sum: u32) -> u16 {
    !(sum as u16)
}

fn pseudo_sum(source: Ipv4, destination: Ipv4, length: u16) -> u32 {
    let mut pseudo = [0u8; 12];
    pseudo[0..4].copy_from_slice(&source);
    pseudo[4..8].copy_from_slice(&destination);
    pseudo[9] = ipv4::PROTOC_UDP;
    pseudo[10..12].copy_from_slice(&length.to_be_bytes());
    add_bytes(0, &pseudo)
}

/// Parse a datagram. `source` and `destination` are the addresses from the IPv4
/// header, which the checksum covers but the datagram itself does not carry.
pub fn parse(
    bytes: &[u8],
    source: Ipv4,
    destination: Ipv4,
) -> Result<(Datagram, &[u8]), &'static str> {
    if bytes.len() < HEADER_LEN {
        return Err("udp datagram shorter than the 8-byte header");
    }
    let length = be16(bytes, 4);
    if (length as usize) < HEADER_LEN {
        return Err("udp length field is below the header size");
    }
    if length as usize > bytes.len() {
        return Err("udp length field exceeds the received bytes");
    }
    let stored = be16(bytes, 6);
    if stored != 0 {
        let mut sum = pseudo_sum(source, destination, length);
        sum = add_bytes(sum, &bytes[..6]);
        sum = add_bytes(sum, &bytes[8..length as usize]);
        if fold(sum) != stored {
            return Err("udp checksum mismatch");
        }
    }
    Ok((
        Datagram {
            source_port: be16(bytes, 0),
            destination_port: be16(bytes, 2),
            length,
            payload_len: length as usize - HEADER_LEN,
        },
        &bytes[HEADER_LEN..length as usize],
    ))
}

/// Append a datagram and its checksum. The IPv4 header must already be in `out`;
/// its payload length is the caller's promise and has to include this header.
pub fn write(
    out: &mut Packet,
    source: Ipv4,
    destination: Ipv4,
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> bool {
    let length = HEADER_LEN + payload.len();
    if length > MAX_LENGTH {
        return false;
    }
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
    let checksum = {
        let datagram = &out.as_slice()[start..];
        let mut sum = pseudo_sum(source, destination, length as u16);
        sum = add_bytes(sum, datagram);
        let value = fold(sum);
        // All zero means "no checksum" on the wire, so a computed zero is sent
        // as all ones instead.
        if value == 0 {
            0xFFFF
        } else {
            value
        }
    };
    out.set_u16_be(start + 6, checksum)
}

/// Parse an IPv6 datagram. The UDP length field is 16 bits and must not be
/// zero; the checksum is mandatory and covers the IPv6 pseudo header with its
/// 32-bit upper-layer length.
pub fn parse_v6(
    bytes: &[u8],
    source: Ipv6,
    destination: Ipv6,
) -> Result<(Datagram, &[u8]), &'static str> {
    if bytes.len() < HEADER_LEN {
        return Err("udp datagram shorter than the 8-byte header");
    }
    let length = be16(bytes, 4);
    if length == 0 {
        return Err("udp length field is zero, which IPv6 does not allow");
    }
    if (length as usize) < HEADER_LEN {
        return Err("udp length field is below the header size");
    }
    if length as usize > bytes.len() {
        return Err("udp length field exceeds the received bytes");
    }
    let stored = be16(bytes, 6);
    if stored == 0 {
        return Err("udp checksum is required over IPv6");
    }
    let mut sum = ipv6::pseudo_header_sum(
        &source,
        &destination,
        ipv6::NEXT_HEADER_UDP,
        length as u32,
    );
    sum = add_bytes(sum, &bytes[..6]);
    sum = add_bytes(sum, &bytes[8..length as usize]);
    if fold(sum) != stored {
        return Err("udp checksum mismatch");
    }
    Ok((
        Datagram {
            source_port: be16(bytes, 0),
            destination_port: be16(bytes, 2),
            length,
            payload_len: length as usize - HEADER_LEN,
        },
        &bytes[HEADER_LEN..length as usize],
    ))
}

/// Append an IPv6 UDP datagram and its mandatory checksum. The pseudo-header
/// length is the 16-bit UDP length value, zero-extended to 32 bits.
pub fn write_v6(
    out: &mut Packet,
    source: Ipv6,
    destination: Ipv6,
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> bool {
    let length = HEADER_LEN + payload.len();
    if length > MAX_LENGTH {
        return false;
    }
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
    let value = {
        let datagram = &out.as_slice()[start..];
        let sum = add_bytes(
            ipv6::pseudo_header_sum(
                &source,
                &destination,
                ipv6::NEXT_HEADER_UDP,
                length as u32,
            ),
            datagram,
        );
        let folded = fold(sum);
        if folded == 0 {
            0xFFFF
        } else {
            folded
        }
    };
    out.set_u16_be(start + 6, value)
}
