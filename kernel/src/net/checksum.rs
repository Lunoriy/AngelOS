//! ANGEL NET CHECKSUM — the one's-complement accumulator behind UDP and TCP.
//!
//! The IPv4 checksum in [`super::ipv4::checksum`] covers a header only and was
//! already verified, so it stays where it is. UDP and TCP need the same sum over
//! a pseudo header plus a payload that may be odd in length, and they need it in
//! two steps: the sender writes a zero field, then the value. This module exposes
//! the accumulator so both transports use one implementation and one set of
//! known-answer tests.

use super::ipv4::Ipv4;

/// Add `bytes` to a running one's-complement sum. The caller folds and
/// complements once at the end, so a pseudo header and a payload can be summed
/// without copying them into one buffer.
pub fn accumulate(mut sum: u32, bytes: &[u8]) -> u32 {
    let mut index = 0usize;
    while index + 1 < bytes.len() {
        sum += u16::from_be_bytes([bytes[index], bytes[index + 1]]) as u32;
        index += 2;
    }
    if index < bytes.len() {
        sum += (bytes[index] as u32) << 8;
    }
    sum
}

/// Fold the carries and take the complement. A complete, correct datagram
/// summed with this function returns `0`.
pub fn finish(sum: u32) -> u16 {
    let mut folded = sum;
    while folded >> 16 != 0 {
        folded = (folded & 0xFFFF) + (folded >> 16);
    }
    !(folded as u16)
}

/// The IPv4 pseudo header from RFC 793/768: addresses, protocol and the length
/// of the transport message in bytes.
pub fn pseudo_sum(source: Ipv4, destination: Ipv4, protocol: u8, length: u16) -> u32 {
    let mut sum = accumulate(0, &source);
    sum = accumulate(sum, &destination);
    sum + protocol as u32 + length as u32
}
