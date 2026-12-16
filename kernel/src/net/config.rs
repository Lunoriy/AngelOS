//! ANGEL NET CONFIG — static address from the persistent store.
//!
//! The kernel does not invent an address at build time. It reads
//! `/etc/network.conf` from the VFS (the `AngelData` store, so it survives a
//! reboot). Without a usable file the interface starts unconfigured
//! (`0.0.0.0/0`, source `default`): the DHCP client in `dhcp.rs` asks for a
//! lease and falls back to a 169.254 link-local address when no server answers.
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
//! `dns` is optional. A DHCP lease fills the same [`Config`] fields, including
//! the server list from option 6, so the resolver asks `dns` (the active
//! server) whichever source supplied it.

use super::ipv4::{self, Ipv4};

/// QEMU's user-mode resolver, used when a static file names no `dns=` line.
pub const DEFAULT_DNS: Ipv4 = [10, 0, 2, 3];
pub const PATH: &str = "/etc/network.conf";
/// Most DNS servers kept from a lease or configuration.
pub const MAX_DNS: usize = angeldhcp::MAX_DNS_SERVERS;

#[derive(Clone, Copy)]
pub struct Config {
    pub address: Ipv4,
    pub prefix: u8,
    pub gateway: Ipv4,
    /// Active resolver in use; `0.0.0.0` disables DNS.
    pub dns: Ipv4,
    /// Servers from the lease or file, in order; the first is `dns` unless one
    /// was set by hand.
    pub dns_servers: [Ipv4; MAX_DNS],
    pub dns_count: u8,
    /// True after `dns set <ipv4>` replaced the active server by hand.
    pub dns_manual: bool,
    /// Where the values came from, printed in the boot log.
    pub source: &'static str,
}

pub const DEFAULT: Config = Config {
    address: [0, 0, 0, 0],
    prefix: 0,
    gateway: [0, 0, 0, 0],
    dns: [0, 0, 0, 0],
    dns_servers: [[0, 0, 0, 0]; MAX_DNS],
    dns_count: 0,
    dns_manual: false,
    source: "default",
};

/// Read the store. Any failure returns the unconfigured default; the boot log
/// reports which one is active.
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
    let mut prefix = 24u8;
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
        (Some(address), Some(gateway)) => {
            let server = dns.unwrap_or(DEFAULT_DNS);
            let mut dns_servers = [[0, 0, 0, 0]; MAX_DNS];
            dns_servers[0] = server;
            Some(Config {
                address,
                prefix,
                gateway,
                dns: server,
                dns_servers,
                dns_count: 1,
                dns_manual: false,
                source: PATH,
            })
        }
        _ => None,
    }
}
