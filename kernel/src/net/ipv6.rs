//! ANGEL NET IPv6 — addresses, headers, pseudo-header checksum and helpers.
//!
//! The address builder turns a MAC into its EUI-64 interface identifier and a
//! link-local address, and builds one global address from a router prefix. The
//! pseudo-header checksum takes the 32-bit upper-layer length that IPv6 uses, so
//! UDP, TCP and ICMPv6 share one folding routine without narrowing the length to
//! 16 bits. Parsing walks the standard extension-header chain and reports any
//! other next header to the caller, so an ICMPv6 Parameter Problem can be sent.

use alloc::string::String;
use core::fmt::Write;

use super::ethernet::Mac;
use super::packet::Packet;

pub type Ipv6 = [u8; 16];

pub const HEADER_LEN: usize = 40;
/// Largest payload that still fits the 1500-byte Ethernet MTU.
pub const PAYLOAD_MAX: usize = 1500 - HEADER_LEN;

pub const NEXT_HEADER_HOP_BY_HOP: u8 = 0;
pub const NEXT_HEADER_TCP: u8 = 6;
pub const NEXT_HEADER_UDP: u8 = 17;
pub const NEXT_HEADER_ROUTING: u8 = 43;
pub const NEXT_HEADER_FRAGMENT: u8 = 44;
pub const NEXT_HEADER_ICMPV6: u8 = 58;
pub const NEXT_HEADER_NONE: u8 = 59;
pub const NEXT_HEADER_DESTINATION: u8 = 60;

pub const HOP_LIMIT: u8 = 64;
pub const ND_HOP_LIMIT: u8 = 255;

pub const UNSPECIFIED: Ipv6 = [0; 16];
pub const ALL_NODES: Ipv6 = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
pub const ALL_ROUTERS: Ipv6 = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];

const MAX_EXTENSION_HEADERS: usize = 8;

#[derive(Clone, Copy)]
pub struct Header {
    pub payload_len: u16,
    pub next_header: u8,
    pub hop_limit: u8,
    pub source: Ipv6,
    pub destination: Ipv6,
}

pub struct Parsed<'a> {
    pub header: Header,
    /// The transport protocol after any extension headers.
    pub next_header: u8,
    pub upper: &'a [u8],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParseKind {
    Malformed,
    /// The next-header byte at `pointer` names a protocol this stack does not
    /// recognise. RFC 4443 answers this with Parameter Problem, code 1.
    UnknownNextHeader { value: u8, pointer: u32 },
}

#[derive(Clone, Copy)]
pub struct ParseFailure {
    pub kind: ParseKind,
    pub message: &'static str,
}

fn malformed(message: &'static str) -> ParseFailure {
    ParseFailure {
        kind: ParseKind::Malformed,
        message,
    }
}

/// Parse the fixed header and walk Hop-by-Hop, Routing and Destination Options
/// headers. Fragment and any other next header are handed back as an unknown
/// next header instead of being dropped without an answer.
pub fn parse(bytes: &[u8]) -> Result<Parsed<'_>, ParseFailure> {
    if bytes.len() < HEADER_LEN {
        return Err(malformed("ipv6 packet shorter than the 40-byte header"));
    }
    if bytes[0] >> 4 != 6 {
        return Err(malformed("ipv6 version field is not 6"));
    }
    let payload_len = u16::from_be_bytes([bytes[4], bytes[5]]);
    let end = HEADER_LEN + payload_len as usize;
    if end > bytes.len() {
        return Err(malformed("ipv6 payload length exceeds the received bytes"));
    }
    let mut source = [0u8; 16];
    source.copy_from_slice(&bytes[8..24]);
    let mut destination = [0u8; 16];
    destination.copy_from_slice(&bytes[24..40]);
    let header = Header {
        payload_len,
        next_header: bytes[6],
        hop_limit: bytes[7],
        source,
        destination,
    };
    let mut next = header.next_header;
    let mut offset = HEADER_LEN;
    let mut pointer = 6u32;
    let mut extensions = 0usize;
    loop {
        match next {
            NEXT_HEADER_TCP | NEXT_HEADER_UDP | NEXT_HEADER_ICMPV6 | NEXT_HEADER_NONE => {
                return Ok(Parsed {
                    header,
                    next_header: next,
                    upper: &bytes[offset..end],
                });
            }
            NEXT_HEADER_HOP_BY_HOP | NEXT_HEADER_ROUTING | NEXT_HEADER_DESTINATION => {
                if offset + 2 > end {
                    return Err(malformed("ipv6 extension header is truncated"));
                }
                let following = bytes[offset];
                let length = (bytes[offset + 1] as usize + 1) * 8;
                if offset + length > end {
                    return Err(malformed(
                        "ipv6 extension header length exceeds the payload",
                    ));
                }
                pointer = offset as u32;
                offset += length;
                next = following;
                extensions += 1;
                if extensions > MAX_EXTENSION_HEADERS {
                    return Err(malformed("too many ipv6 extension headers"));
                }
            }
            value => {
                return Err(ParseFailure {
                    kind: ParseKind::UnknownNextHeader { value, pointer },
                    message: "ipv6 next header is not recognised",
                });
            }
        }
    }
}

/// Append a 40-byte header without extension headers. The caller appends
/// exactly `payload_len` bytes next.
pub fn write(
    out: &mut Packet,
    source: Ipv6,
    destination: Ipv6,
    next_header: u8,
    hop_limit: u8,
    payload_len: usize,
) -> bool {
    if payload_len > PAYLOAD_MAX {
        return false;
    }
    let start = out.len();
    let ok = out.push(&[0x60, 0, 0, 0])
        && out.push_u16_be(payload_len as u16)
        && out.push_u8(next_header)
        && out.push_u8(hop_limit)
        && out.push(&source)
        && out.push(&destination);
    if !ok {
        out.truncate(out.len() - start);
        return false;
    }
    true
}

/// One's-complement sum of a byte string, folded so the accumulator stays small.
pub fn add_bytes(mut sum: u32, bytes: &[u8]) -> u32 {
    let mut index = 0usize;
    while index + 1 < bytes.len() {
        sum += u16::from_be_bytes([bytes[index], bytes[index + 1]]) as u32;
        index += 2;
    }
    if index < bytes.len() {
        sum += (bytes[index] as u32) << 8;
    }
    fold_sum(sum)
}

fn fold_sum(mut sum: u32) -> u32 {
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    sum
}

/// Internet checksum (RFC 1071). `0` means the covered bytes are consistent.
pub fn checksum(bytes: &[u8]) -> u16 {
    !(add_bytes(0, bytes) as u16)
}

/// One's-complement sum of the IPv6 pseudo header fields (RFC 8200 §8.1):
/// source, destination, the 32-bit upper-layer length and the next header.
pub fn pseudo_header_sum(
    source: &Ipv6,
    destination: &Ipv6,
    next_header: u8,
    upper_len: u32,
) -> u32 {
    let mut sum = add_bytes(0, source);
    sum = add_bytes(sum, destination);
    sum += (upper_len >> 16) as u32;
    sum += (upper_len & 0xFFFF) as u32;
    sum += next_header as u32;
    fold_sum(sum)
}

/// Folded sum covering the pseudo header and the upper-layer packet.
pub fn upper_checksum_sum(
    source: &Ipv6,
    destination: &Ipv6,
    next_header: u8,
    upper: &[u8],
) -> u32 {
    let sum = pseudo_header_sum(source, destination, next_header, upper.len() as u32);
    add_bytes(sum, upper)
}

pub fn upper_checksum(source: &Ipv6, destination: &Ipv6, next_header: u8, upper: &[u8]) -> u16 {
    !(upper_checksum_sum(source, destination, next_header, upper) as u16)
}

pub fn verify_upper_checksum(
    source: &Ipv6,
    destination: &Ipv6,
    next_header: u8,
    upper: &[u8],
) -> bool {
    upper_checksum_sum(source, destination, next_header, upper) == 0xFFFF
}

/// EUI-64 interface identifier from a 48-bit MAC: flip the universal/local bit
/// and insert the `ff:fe` marker in the middle.
pub fn eui64_interface_id(mac: Mac) -> [u8; 8] {
    [
        mac[0] ^ 0x02,
        mac[1],
        mac[2],
        0xFF,
        0xFE,
        mac[3],
        mac[4],
        mac[5],
    ]
}

/// Link-local address `fe80::/64` with the EUI-64 interface identifier.
pub fn link_local(mac: Mac) -> Ipv6 {
    let mut address = [0u8; 16];
    address[0] = 0xFE;
    address[1] = 0x80;
    address[8..16].copy_from_slice(&eui64_interface_id(mac));
    address
}

/// Build a global unicast address from a router prefix and the EUI-64 interface
/// identifier. Prefix lengths above 64 leave no room for the interface ID and
/// are refused.
pub fn from_prefix_eui64(prefix: Ipv6, prefix_len: u8, mac: Mac) -> Option<Ipv6> {
    if prefix_len == 0 || prefix_len > 64 {
        return None;
    }
    if is_multicast(&prefix) || is_link_local(&prefix) || is_unspecified(&prefix) {
        return None;
    }
    let mut address = prefix;
    let full = (prefix_len / 8) as usize;
    let rest = prefix_len % 8;
    if full < 16 {
        if rest != 0 {
            address[full] &= 0xFF << (8 - rest);
            for byte in address.iter_mut().skip(full + 1) {
                *byte = 0;
            }
        } else {
            for byte in address.iter_mut().skip(full) {
                *byte = 0;
            }
        }
    }
    address[8..16].copy_from_slice(&eui64_interface_id(mac));
    Some(address)
}

pub fn is_unspecified(address: &Ipv6) -> bool {
    address.iter().all(|byte| *byte == 0)
}

pub fn is_loopback(address: &Ipv6) -> bool {
    address[..15].iter().all(|byte| *byte == 0) && address[15] == 1
}

pub fn is_multicast(address: &Ipv6) -> bool {
    address[0] == 0xFF
}

pub fn is_link_local(address: &Ipv6) -> bool {
    address[0] == 0xFE && address[1] & 0xC0 == 0x80
}

/// A unicast address that can carry global traffic. `fec0::/16` counts here:
/// QEMU's user-mode network uses it as the guest prefix.
pub fn is_unicast_global(address: &Ipv6) -> bool {
    !is_unspecified(address)
        && !is_loopback(address)
        && !is_multicast(address)
        && !is_link_local(address)
}

/// Solicited-node multicast address `ff02::1:ffXX:XXXX` for `address`.
pub fn solicited_node_multicast(address: &Ipv6) -> Ipv6 {
    let mut multicast = ALL_NODES;
    multicast[11] = 0x01;
    multicast[12] = 0xFF;
    multicast[13] = address[13];
    multicast[14] = address[14];
    multicast[15] = address[15];
    multicast
}

/// Ethernet multicast address `33:33:XX:XX:XX:XX` for an IPv6 multicast group.
pub fn multicast_ethernet(address: &Ipv6) -> Mac {
    [
        0x33,
        0x33,
        address[12],
        address[13],
        address[14],
        address[15],
    ]
}

pub fn same_subnet(a: Ipv6, b: Ipv6, prefix_len: u8) -> bool {
    let bits = prefix_len.min(128) as usize;
    let full = bits / 8;
    let rest = bits % 8;
    if a[..full] != b[..full] {
        return false;
    }
    if rest == 0 {
        return true;
    }
    let mask = 0xFFu8 << (8 - rest);
    (a[full] & mask) == (b[full] & mask)
}

fn parse_group(part: &str) -> Option<u16> {
    if part.is_empty() || part.len() > 4 {
        return None;
    }
    let mut value = 0u16;
    for byte in part.bytes() {
        let digit = match byte {
            b'0'..=b'9' => (byte - b'0') as u16,
            b'a'..=b'f' => (byte - b'a' + 10) as u16,
            b'A'..=b'F' => (byte - b'A' + 10) as u16,
            _ => return None,
        };
        value = (value << 4) | digit;
    }
    Some(value)
}

/// Parse the textual notation with one `::` compression. Zone suffixes and
/// embedded IPv4 forms are refused rather than half-understood.
pub fn parse_text(text: &str) -> Option<Ipv6> {
    if text.is_empty() {
        return None;
    }
    let mut groups = [0u16; 8];
    if let Some((head, tail)) = text.split_once("::") {
        if tail.contains("::") {
            return None;
        }
        let mut head_count = 0usize;
        if !head.is_empty() {
            for part in head.split(':') {
                if head_count >= 8 {
                    return None;
                }
                groups[head_count] = parse_group(part)?;
                head_count += 1;
            }
        }
        let mut tail_groups = [0u16; 8];
        let mut tail_count = 0usize;
        if !tail.is_empty() {
            for part in tail.split(':') {
                if tail_count >= 8 {
                    return None;
                }
                tail_groups[tail_count] = parse_group(part)?;
                tail_count += 1;
            }
        }
        if head_count + tail_count >= 8 {
            return None;
        }
        let tail_start = 8 - tail_count;
        for index in 0..tail_count {
            groups[tail_start + index] = tail_groups[index];
        }
    } else {
        let mut count = 0usize;
        for part in text.split(':') {
            if count >= 8 {
                return None;
            }
            groups[count] = parse_group(part)?;
            count += 1;
        }
        if count != 8 {
            return None;
        }
    }
    let mut address = [0u8; 16];
    for (index, group) in groups.iter().enumerate() {
        address[index * 2..index * 2 + 2].copy_from_slice(&group.to_be_bytes());
    }
    Some(address)
}

/// RFC 5952 text: lower-case hex, no leading zeros, longest zero run compressed
/// when it has at least two groups.
pub fn format(address: Ipv6) -> String {
    let mut groups = [0u16; 8];
    for (index, group) in groups.iter_mut().enumerate() {
        *group = u16::from_be_bytes([address[index * 2], address[index * 2 + 1]]);
    }
    let mut best_start = usize::MAX;
    let mut best_len = 0usize;
    let mut index = 0usize;
    while index < 8 {
        if groups[index] == 0 {
            let start = index;
            while index < 8 && groups[index] == 0 {
                index += 1;
            }
            let len = index - start;
            if len >= 2 && len > best_len {
                best_start = start;
                best_len = len;
            }
        } else {
            index += 1;
        }
    }
    let mut out = String::new();
    let mut wrote = false;
    let mut index = 0usize;
    while index < 8 {
        if index == best_start {
            out.push_str("::");
            wrote = true;
            index += best_len;
            continue;
        }
        if wrote && !out.ends_with(':') {
            out.push(':');
        }
        let _ = write!(&mut out, "{:x}", groups[index]);
        wrote = true;
        index += 1;
    }
    out
}

/// One address selected from the A and AAAA answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Address {
    V4([u8; 4]),
    V6(Ipv6),
}

/// Prefer an AAAA answer when this host has a global IPv6 address. Without a
/// global address only IPv4 is usable, even when an AAAA answer exists.
pub fn prefer_v6(
    has_global_v6: bool,
    v4: Option<[u8; 4]>,
    v6: Option<Ipv6>,
) -> Option<Address> {
    match (has_global_v6, v6, v4) {
        (true, Some(v6), _) => Some(Address::V6(v6)),
        (_, _, Some(v4)) => Some(Address::V4(v4)),
        _ => None,
    }
}
