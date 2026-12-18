//! ANGEL NET NEIGHBOR — IPv6 neighbor table with a timeout.
//!
//! Entries map an IPv6 address to a link-layer address and expire after
//! [`TIMEOUT_MS`]. The clock is passed in, never read here, so the timeout is
//! testable without a NIC. A full table replaces the entry that expires first.

use super::ethernet::Mac;
use super::ipv6::Ipv6;

pub const TIMEOUT_MS: u64 = 30_000;
pub const MAX_ENTRIES: usize = 16;

#[derive(Clone, Copy)]
struct Entry {
    address: Ipv6,
    mac: Mac,
    expires_ms: u64,
    used: bool,
}

pub struct Cache {
    entries: [Entry; MAX_ENTRIES],
}

impl Cache {
    pub const fn new() -> Self {
        Cache {
            entries: [Entry {
                address: [0; 16],
                mac: [0; 6],
                expires_ms: 0,
                used: false,
            }; MAX_ENTRIES],
        }
    }

    pub fn clear(&mut self) {
        for entry in &mut self.entries {
            entry.used = false;
            entry.expires_ms = 0;
        }
    }

    pub fn lookup(&self, address: Ipv6, now_ms: u64) -> Option<Mac> {
        for entry in &self.entries {
            if entry.used && entry.address == address && now_ms < entry.expires_ms {
                return Some(entry.mac);
            }
        }
        None
    }

    /// Insert or refresh one mapping.
    pub fn insert(&mut self, address: Ipv6, mac: Mac, now_ms: u64) {
        for entry in &mut self.entries {
            if entry.used && entry.address == address {
                entry.mac = mac;
                entry.expires_ms = now_ms.saturating_add(TIMEOUT_MS);
                return;
            }
        }
        for entry in &mut self.entries {
            if !entry.used {
                entry.address = address;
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
        entry.address = address;
        entry.mac = mac;
        entry.expires_ms = now_ms.saturating_add(TIMEOUT_MS);
        entry.used = true;
    }

    pub fn remove(&mut self, address: Ipv6) {
        for entry in &mut self.entries {
            if entry.used && entry.address == address {
                entry.used = false;
                entry.expires_ms = 0;
            }
        }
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

    /// One live entry with the time left before it expires.
    pub fn at(&self, index: usize, now_ms: u64) -> Option<(Ipv6, Mac, u64)> {
        let entry = self.entries.get(index)?;
        if !entry.used || now_ms >= entry.expires_ms {
            return None;
        }
        Some((entry.address, entry.mac, entry.expires_ms - now_ms))
    }

}
