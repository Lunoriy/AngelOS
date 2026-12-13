//! ANGEL NET ARP — Ethernet/IPv4 address resolution with a timed cache.
//!
//! Only the 28-byte Ethernet/IPv4 form is accepted. A message with another
//! hardware type, protocol type, address length or operation is rejected during
//! parsing, so the stack never answers something it does not implement.
//!
//! Cache entries expire after [`TIMEOUT_MS`]; lookups take the current time, so
//! the cache never needs a clock of its own and the timeout is testable.

use super::ethernet::{self, Mac, BROADCAST};
use super::ipv4::Ipv4;
use super::packet::Packet;

pub const LEN: usize = 28;
pub const HTYPE_ETHERNET: u16 = 1;
pub const PTYPE_IPV4: u16 = 0x0800;
pub const HLEN: u8 = 6;
pub const PLEN: u8 = 4;
pub const OP_REQUEST: u16 = 1;
pub const OP_REPLY: u16 = 2;

pub const TIMEOUT_MS: u64 = 60_000;
pub const MAX_ENTRIES: usize = 8;

#[derive(Clone, Copy)]
pub struct Message {
    pub operation: u16,
    pub sender_mac: Mac,
    pub sender_ip: Ipv4,
    pub target_mac: Mac,
    pub target_ip: Ipv4,
}

fn mac_at(bytes: &[u8], offset: usize) -> Mac {
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&bytes[offset..offset + 6]);
    mac
}

fn ipv4_at(bytes: &[u8], offset: usize) -> Ipv4 {
    let mut ip = [0u8; 4];
    ip.copy_from_slice(&bytes[offset..offset + 4]);
    ip
}

/// Parse one ARP message. Every length and identifier is checked before a byte
/// is read.
pub fn parse(bytes: &[u8]) -> Result<Message, &'static str> {
    if bytes.len() < LEN {
        return Err("arp message shorter than 28 bytes");
    }
    let htype = u16::from_be_bytes([bytes[0], bytes[1]]);
    let ptype = u16::from_be_bytes([bytes[2], bytes[3]]);
    if htype != HTYPE_ETHERNET {
        return Err("arp hardware type is not Ethernet");
    }
    if ptype != PTYPE_IPV4 {
        return Err("arp protocol type is not IPv4");
    }
    if bytes[4] != HLEN || bytes[5] != PLEN {
        return Err("arp hardware/protocol address length is not 6/4");
    }
    let operation = u16::from_be_bytes([bytes[6], bytes[7]]);
    if operation != OP_REQUEST && operation != OP_REPLY {
        return Err("arp operation is not request or reply");
    }
    Ok(Message {
        operation,
        sender_mac: mac_at(bytes, 8),
        sender_ip: ipv4_at(bytes, 14),
        target_mac: mac_at(bytes, 18),
        target_ip: ipv4_at(bytes, 24),
    })
}

fn write_body(
    out: &mut Packet,
    operation: u16,
    sender_mac: Mac,
    sender_ip: Ipv4,
    target_mac: Mac,
    target_ip: Ipv4,
) -> bool {
    out.push_u16_be(HTYPE_ETHERNET)
        && out.push_u16_be(PTYPE_IPV4)
        && out.push_u8(HLEN)
        && out.push_u8(PLEN)
        && out.push_u16_be(operation)
        && out.push(&sender_mac)
        && out.push(&sender_ip)
        && out.push(&target_mac)
        && out.push(&target_ip)
}

/// Start a broadcast request for `target_ip`. The caller sends the frame.
pub fn write_request(
    out: &mut Packet,
    sender_mac: Mac,
    sender_ip: Ipv4,
    target_ip: Ipv4,
) -> bool {
    ethernet::write(out, BROADCAST, sender_mac, ethernet::ETHERTYPE_ARP)
        && write_body(out, OP_REQUEST, sender_mac, sender_ip, [0; 6], target_ip)
        && out.pad_to_min()
}

/// Answer a request. `request` is the parsed message; it is used only through
/// its checked fields.
pub fn write_reply(
    out: &mut Packet,
    sender_mac: Mac,
    sender_ip: Ipv4,
    request: &Message,
) -> bool {
    ethernet::write(out, request.sender_mac, sender_mac, ethernet::ETHERTYPE_ARP)
        && write_body(
            out,
            OP_REPLY,
            sender_mac,
            sender_ip,
            request.sender_mac,
            request.sender_ip,
        )
        && out.pad_to_min()
}

#[derive(Clone, Copy)]
struct Entry {
    ip: Ipv4,
    mac: Mac,
    expires_ms: u64,
    used: bool,
}

/// Fixed-size cache. The clock is passed in, never read here.
pub struct Cache {
    entries: [Entry; MAX_ENTRIES],
    next: usize,
}

impl Cache {
    pub const fn new() -> Self {
        Cache {
            entries: [Entry {
                ip: [0; 4],
                mac: [0; 6],
                expires_ms: 0,
                used: false,
            }; MAX_ENTRIES],
            next: 0,
        }
    }

    pub fn clear(&mut self) {
        for entry in &mut self.entries {
            entry.used = false;
            entry.expires_ms = 0;
        }
        self.next = 0;
    }

    pub fn lookup(&self, ip: Ipv4, now_ms: u64) -> Option<Mac> {
        for entry in &self.entries {
            if entry.used && entry.ip == ip && now_ms < entry.expires_ms {
                return Some(entry.mac);
            }
        }
        None
    }

    /// Insert or refresh one mapping. A full cache replaces the entry that
    /// expires first, so a chatty peer cannot pin the table.
    pub fn insert(&mut self, ip: Ipv4, mac: Mac, now_ms: u64) {
        for entry in &mut self.entries {
            if entry.used && entry.ip == ip {
                entry.mac = mac;
                entry.expires_ms = now_ms.saturating_add(TIMEOUT_MS);
                return;
            }
        }
        for entry in &mut self.entries {
            if !entry.used {
                entry.ip = ip;
                entry.mac = mac;
                entry.expires_ms = now_ms.saturating_add(TIMEOUT_MS);
                entry.used = true;
                return;
            }
        }
        let mut victim = 0usize;
        let mut soonest = u64::MAX;
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.expires_ms < soonest {
                soonest = entry.expires_ms;
                victim = index;
            }
        }
        let entry = &mut self.entries[victim];
        entry.ip = ip;
        entry.mac = mac;
        entry.expires_ms = now_ms.saturating_add(TIMEOUT_MS);
        entry.used = true;
    }

    /// Drop expired entries. Returns how many were removed.
    pub fn expire(&mut self, now_ms: u64) -> usize {
        let mut removed = 0usize;
        for entry in &mut self.entries {
            if entry.used && now_ms >= entry.expires_ms {
                entry.used = false;
                removed += 1;
            }
        }
        removed
    }

    pub fn len(&self, now_ms: u64) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.used && now_ms < entry.expires_ms)
            .count()
    }

    pub fn at(&self, index: usize, now_ms: u64) -> Option<(Ipv4, Mac, u64)> {
        let entry = self.entries.get(index)?;
        if !entry.used || now_ms >= entry.expires_ms {
            return None;
        }
        Some((entry.ip, entry.mac, entry.expires_ms - now_ms))
    }

    pub fn next_slot(&self) -> usize {
        self.next
    }
}
