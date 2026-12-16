//! ANGEL NET IPv4 — header parsing, checksum and the append path.
//!
//! Parsing validates the version, the header length, the total-length field and
//! the header checksum before it hands out a payload slice. Fragments are
//! rejected in this slice: there is no reassembly buffer yet, and a parser that
//! silently accepted a fragment offset would hand a partial datagram upward.

use super::packet::Packet;

pub const HEADER_MIN: usize = 20;
pub const PROTOC_ICMP: u8 = 1;
pub const PROTOC_TCP: u8 = 6;
pub const PROTOC_UDP: u8 = 17;
/// Largest payload that still fits the 1500-byte Ethernet MTU.
pub const PAYLOAD_MAX: usize = 1500 - HEADER_MIN;
pub type Ipv4 = [u8; 4];

#[derive(Clone, Copy)]
pub struct Header {
    pub total_length: u16,
    pub protocol: u8,
    pub ttl: u8,
    pub source: Ipv4,
    pub destination: Ipv4,
    pub header_len: usize,
    pub payload_len: usize,
}

fn ipv4_at(bytes: &[u8], offset: usize) -> Ipv4 {
    let mut ip = [0u8; 4];
    ip.copy_from_slice(&bytes[offset..offset + 4]);
    ip
}

/// Internet checksum (RFC 1071). `0` means the covered bytes are consistent.
pub fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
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
    !(sum as u16)
}

pub fn parse(bytes: &[u8]) -> Result<(Header, &[u8]), &'static str> {
    if bytes.len() < HEADER_MIN {
        return Err("ipv4 packet shorter than the 20-byte fixed header");
    }
    if bytes[0] >> 4 != 4 {
        return Err("ipv4 version field is not 4");
    }
    let header_len = (bytes[0] & 0x0F) as usize * 4;
    if header_len < HEADER_MIN {
        return Err("ipv4 IHL is below the 5-word minimum");
    }
    if header_len > bytes.len() {
        return Err("ipv4 header length exceeds the supplied bytes");
    }
    let total_length = u16::from_be_bytes([bytes[2], bytes[3]]);
    if (total_length as usize) < header_len {
        return Err("ipv4 total length is shorter than its own header");
    }
    if total_length as usize > bytes.len() {
        return Err("ipv4 total length exceeds the received bytes");
    }
    if checksum(&bytes[..header_len]) != 0 {
        return Err("ipv4 header checksum mismatch");
    }
    let flags_fragment = u16::from_be_bytes([bytes[6], bytes[7]]);
    if flags_fragment & 0x2000 != 0 || flags_fragment & 0x1FFF != 0 {
        return Err("ipv4 fragments are not supported in this slice");
    }
    let payload_len = total_length as usize - header_len;
    Ok((
        Header {
            total_length,
            protocol: bytes[9],
            ttl: bytes[8],
            source: ipv4_at(bytes, 12),
            destination: ipv4_at(bytes, 16),
            header_len,
            payload_len,
        },
        &bytes[header_len..header_len + payload_len],
    ))
}

/// Append a 20-byte header without options. The caller appends exactly
/// `payload_len` bytes next; the total-length field and the checksum are already
/// consistent with that promise.
pub fn write(
    out: &mut Packet,
    source: Ipv4,
    destination: Ipv4,
    protocol: u8,
    ttl: u8,
    identification: u16,
    payload_len: usize,
) -> bool {
    if payload_len > PAYLOAD_MAX {
        return false;
    }
    let total_length = HEADER_MIN + payload_len;
    let start = out.len();
    let ok = out.push_u8(0x45)
        && out.push_u8(0)
        && out.push_u16_be(total_length as u16)
        && out.push_u16_be(identification)
        && out.push_u16_be(0x4000) // do not fragment
        && out.push_u8(ttl)
        && out.push_u8(protocol)
        && out.push_u16_be(0)
        && out.push(&source)
        && out.push(&destination);
    if !ok {
        out.truncate(out.len() - start);
        return false;
    }
    let checksum = checksum(&out.as_slice()[start..start + HEADER_MIN]);
    out.set_u16_be(start + 10, checksum)
}

pub fn same_subnet(a: Ipv4, b: Ipv4, prefix: u8) -> bool {
    let bits = prefix.min(32) as u32;
    if bits == 0 {
        return true;
    }
    let mask = u32::MAX << (32 - bits);
    let left = u32::from_be_bytes(a) & mask;
    let right = u32::from_be_bytes(b) & mask;
    left == right
}

pub fn format(ip: Ipv4) -> alloc::string::String {
    alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

/// Parse dotted-decimal notation. Rejects a missing or extra octet and any octet
/// above 255.
pub fn parse_text(text: &str) -> Option<Ipv4> {
    let mut octets = [0u8; 4];
    let mut count = 0usize;
    for part in text.split('.') {
        if count == 4 || part.is_empty() || part.len() > 3 {
            return None;
        }
        let mut value = 0u32;
        for byte in part.bytes() {
            if !byte.is_ascii_digit() {
                return None;
            }
            value = value * 10 + (byte - b'0') as u32;
        }
        if value > 255 {
            return None;
        }
        octets[count] = value as u8;
        count += 1;
    }
    if count == 4 {
        Some(octets)
    } else {
        None
    }
}
