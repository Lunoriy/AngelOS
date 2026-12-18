//! ANGEL NET ETHERNET — 14-byte header, framing bounds and the append path.
//!
//! Parsing never indexes past the slice: the 14-byte header is checked first and
//! the payload is handed out as the remaining bytes. Building appends through
//! [`Packet`], so a caller cannot place a payload that does not fit.

use super::packet::{Packet, MAX_FRAME};

pub const HEADER_LEN: usize = 14;
pub const ETHERTYPE_IPV4: u16 = 0x0800;
pub const ETHERTYPE_ARP: u16 = 0x0806;
pub const ETHERTYPE_IPV6: u16 = 0x86DD;
/// Largest payload an Ethernet II frame may carry without a VLAN tag.
pub const PAYLOAD_MAX: usize = MAX_FRAME - HEADER_LEN;

pub type Mac = [u8; 6];
pub const BROADCAST: Mac = [0xFF; 6];

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub destination: Mac,
    pub source: Mac,
    pub ethertype: u16,
}

fn mac_at(bytes: &[u8], offset: usize) -> Mac {
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&bytes[offset..offset + 6]);
    mac
}

/// Parse only the header. `frame` must contain the full header.
pub fn parse(frame: &[u8]) -> Result<Header, &'static str> {
    if frame.len() < HEADER_LEN {
        return Err("ethernet frame shorter than the 14-byte header");
    }
    Ok(Header {
        destination: mac_at(frame, 0),
        source: mac_at(frame, 6),
        ethertype: u16::from_be_bytes([frame[12], frame[13]]),
    })
}

/// Parse the header and return the payload slice that follows it.
pub fn payload(frame: &[u8]) -> Result<(Header, &[u8]), &'static str> {
    let header = parse(frame)?;
    Ok((header, &frame[HEADER_LEN..]))
}

/// Append a header. The payload is appended by the caller immediately after.
pub fn write(out: &mut Packet, destination: Mac, source: Mac, ethertype: u16) -> bool {
    out.push(&destination) && out.push(&source) && out.push_u16_be(ethertype)
}

pub fn is_broadcast(mac: &Mac) -> bool {
    *mac == BROADCAST
}

pub fn is_multicast(mac: &Mac) -> bool {
    mac[0] & 0x01 != 0
}

pub fn is_unicast_for(mac: &Mac, ours: &Mac) -> bool {
    !is_multicast(mac) && mac == ours
}
