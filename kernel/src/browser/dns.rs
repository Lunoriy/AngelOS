//! ANGEL BROWSER DNS — one A query over UDP, and the answer.
//!
//! There is no resolver in this kernel: the network stack stops at ICMP today
//! (`kernel/src/net/`), the address of the resolver is not in
//! `/etc/network.conf`, and the browser should not invent one. The default is
//! therefore the QEMU user-mode DNS server at `10.0.2.3`, which is the same
//! host-forwarding address the network stack already uses for its default
//! configuration; a machine with a real resolver passes its address in.
//!
//! The query is a single question (type A, class IN) with recursion desired. The
//! parser accepts compressed names, walks the answer section and returns the
//! first A record. Anything else is a named failure, not an empty address.

use alloc::vec::Vec;

/// QEMU user-mode networking forwards DNS here.
pub const DEFAULT_SERVER: [u8; 4] = [10, 0, 2, 3];
/// The resolver port. Named, because the transport is by then a UDP datagram.
pub const DEFAULT_PORT: u16 = 53;

pub const TYPE_A: u16 = 1;
pub const CLASS_IN: u16 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DnsError {
    /// The name has an empty or over-long label, or is too long overall.
    BadName,
    /// The packet ended before its own fields did.
    Truncated,
    /// The transaction identifier does not match.
    WrongId,
    /// Answer is not a response, or not for our question.
    NotAnAnswer,
    /// The server answered with a non-zero response code.
    Refused(u8),
    /// The answer section holds no A record.
    NoAddress,
}

/// Build the query packet: header, one question, no additional records.
pub fn build_query(name: &str, id: u16) -> Result<Vec<u8>, DnsError> {
    let mut packet = Vec::with_capacity(64);
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&0x0100u16.to_be_bytes()); // recursion desired
    packet.extend_from_slice(&1u16.to_be_bytes()); // questions
    packet.extend_from_slice(&0u16.to_be_bytes()); // answers
    packet.extend_from_slice(&0u16.to_be_bytes()); // authority
    packet.extend_from_slice(&0u16.to_be_bytes()); // additional
    let trimmed = name.trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(DnsError::BadName);
    }
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(DnsError::BadName);
        }
        packet.push(label.len() as u8);
        packet.extend_from_slice(label.as_bytes());
    }
    packet.push(0);
    packet.extend_from_slice(&TYPE_A.to_be_bytes());
    packet.extend_from_slice(&CLASS_IN.to_be_bytes());
    Ok(packet)
}

/// Read the first A record from a response. CNAMEs are followed by the server,
/// so the address of the canonical name is what arrives here.
pub fn parse_address(packet: &[u8], id: u16) -> Result<[u8; 4], DnsError> {
    if packet.len() < 12 {
        return Err(DnsError::Truncated);
    }
    let response_id = u16::from_be_bytes([packet[0], packet[1]]);
    if response_id != id {
        return Err(DnsError::WrongId);
    }
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if flags & 0x8000 == 0 {
        return Err(DnsError::NotAnAnswer);
    }
    let rcode = (flags & 0x000F) as u8;
    if rcode != 0 {
        return Err(DnsError::Refused(rcode));
    }
    let questions = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let answers = u16::from_be_bytes([packet[6], packet[7]]) as usize;

    let mut offset = 12usize;
    for _ in 0..questions {
        offset = skip_name(packet, offset)?;
        offset = offset.checked_add(4).ok_or(DnsError::Truncated)?; // type + class
        if offset > packet.len() {
            return Err(DnsError::Truncated);
        }
    }
    for _ in 0..answers {
        offset = skip_name(packet, offset)?;
        if offset + 10 > packet.len() {
            return Err(DnsError::Truncated);
        }
        let kind = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
        let length = u16::from_be_bytes([packet[offset + 8], packet[offset + 9]]) as usize;
        offset += 10;
        if offset + length > packet.len() {
            return Err(DnsError::Truncated);
        }
        if kind == TYPE_A && length == 4 {
            return Ok([packet[offset], packet[offset + 1], packet[offset + 2], packet[offset + 3]]);
        }
        offset += length;
    }
    Err(DnsError::NoAddress)
}

/// Step over a (possibly compressed) name and return the offset after it.
fn skip_name(packet: &[u8], mut offset: usize) -> Result<usize, DnsError> {
    loop {
        let length = *packet.get(offset).ok_or(DnsError::Truncated)?;
        if length == 0 {
            return Ok(offset + 1);
        }
        if length & 0xC0 == 0xC0 {
            return Ok(offset + 2);
        }
        offset += 1 + length as usize;
        if offset > packet.len() {
            return Err(DnsError::Truncated);
        }
    }
}

/// Human-readable error line for the window.
pub fn error_text(error: DnsError, name: &str) -> alloc::string::String {
    use alloc::string::ToString;
    match error {
        DnsError::BadName => alloc::format!("DNS: '{}' is not a usable name", name),
        DnsError::Truncated => alloc::format!("DNS: the reply for '{}' was cut short", name),
        DnsError::WrongId => alloc::format!("DNS: the reply for '{}' carries another id", name),
        DnsError::NotAnAnswer => alloc::format!("DNS: '{}' did not answer a response", name),
        DnsError::Refused(code) => {
            alloc::format!("DNS: '{}' was refused (rcode {})", name, code).to_string()
        }
        DnsError::NoAddress => alloc::format!("DNS: '{}' has no A record", name),
    }
}
