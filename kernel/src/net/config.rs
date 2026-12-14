//! ANGEL NET CONFIG — static address from the persistent store.
//!
//! The kernel does not invent an address at build time. It reads
//! `/etc/network.conf` from the VFS (the `AngelData` store, so it survives a
//! reboot) and falls back to the documented QEMU user-mode default when the file
//! is absent or unusable.
//!
//! File format: `key=value` tokens separated by newlines or spaces; `#` starts
//! a comment for the rest of its line:
//!
//! ```text
//! address=10.0.2.15/24
//! gateway=10.0.2.2
//! dns=10.0.2.3
//! ```
//!
//! `dns` is optional: without it the resolver uses [`DEFAULT_DNS`], the QEMU
//! user-mode resolver. A DHCP lease fills the same [`Config`], so the resolver
//! asks the same field whichever one supplied it.

use super::ipv4::{self, Ipv4};

pub const DEFAULT_ADDRESS: Ipv4 = [10, 0, 2, 15];
pub const DEFAULT_PREFIX: u8 = 24;
pub const DEFAULT_GATEWAY: Ipv4 = [10, 0, 2, 2];
/// QEMU's user-mode resolver, the only server a default image can reach.
pub const DEFAULT_DNS: Ipv4 = [10, 0, 2, 3];
pub const PATH: &str = "/etc/network.conf";

#[derive(Clone, Copy)]
pub struct Config {
    pub address: Ipv4,
    pub prefix: u8,
    pub gateway: Ipv4,
    /// Recursive resolver the DNS client asks; `0.0.0.0` disables it.
    pub dns: Ipv4,
    /// Where the values came from, printed in the boot log.
    pub source: &'static str,
}

pub const DEFAULT: Config = Config {
    address: DEFAULT_ADDRESS,
    prefix: DEFAULT_PREFIX,
    gateway: DEFAULT_GATEWAY,
    dns: DEFAULT_DNS,
    source: "default",
};

/// Read the store. Any failure returns the default; the boot log reports which
/// one is active.
pub fn load() -> Config {
    let bytes = match crate::vfs::read_file(PATH, 0, 0) {
        Ok(bytes) => bytes,
        Err(_) => return DEFAULT,
    };
    let text = match core::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(_) => return DEFAULT,
    };
    match parse(text) {
        Some(config) => config,
        None => DEFAULT,
    }
}

/// Parse the documented format. Returns `None` when no usable key is present, so
/// a half-written file cannot replace the default with zeros.
pub fn parse(text: &str) -> Option<Config> {
    let mut address = None;
    let mut prefix = DEFAULT_PREFIX;
    let mut gateway = None;
    let mut dns = None;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        for token in line.split_whitespace() {
            let Some((key, value)) = token.split_once('=') else {
                continue;
            };
            match key {
                "address" => {
                    let (ip, length) = match value.split_once('/') {
                        Some((ip, length)) => (ip, Some(length)),
                        None => (value, None),
                    };
                    let Some(ip) = ipv4::parse_text(ip) else {
                        continue;
                    };
                    if let Some(length) = length {
                        let Ok(bits) = length.parse::<u8>() else {
                            continue;
                        };
                        if bits > 32 {
                            continue;
                        }
                        prefix = bits;
                    }
                    address = Some(ip);
                }
                "gateway" => {
                    if let Some(ip) = ipv4::parse_text(value) {
                        gateway = Some(ip);
                    }
                }
                "dns" => {
                    if let Some(ip) = ipv4::parse_text(value) {
                        dns = Some(ip);
                    }
                }
                _ => {}
            }
        }
    }
    match (address, gateway) {
        (Some(address), Some(gateway)) => Some(Config {
            address,
            prefix,
            gateway,
            dns: dns.unwrap_or(DEFAULT_DNS),
            source: PATH,
        }),
        _ => None,
    }
}
