//! ANGEL BROWSER NET — the transport the TCP client runs on.
//!
//! `kernel/src/net/` owns the e1000, ARP and IPv4. This adapter borrows them and
//! nothing else: frames leave through `e1000::transmit` with an IPv4 header
//! built by `ipv4::write`, and frames arrive straight from `e1000::receive`.
//! The stack's own dispatcher is not used, because it drops anything that is not
//! ICMP and its counters would count our TCP traffic as unsupported.
//!
//! The cost of going around the dispatcher is honest and small: while a fetch is
//! running, unrelated frames are dropped, including ARP replies. The ARP entry
//! for the next hop is resolved before the first byte is sent, so a page
//! transfer does not need another one. `peer_mac` is the Ethernet destination:
//! the peer itself on the local subnet, or the gateway for a remote peer.

use super::tcp::Wire;
use crate::net::{ethernet, ipv4, packet::Packet};
use alloc::vec::Vec;

const TTL: u8 = 64;
/// Frames examined per `receive` call before giving the CPU back.
const POLL_BATCH: usize = 16;

pub struct KernelWire {
    peer_ip: [u8; 4],
    peer_mac: ethernet::Mac,
    local_ip: [u8; 4],
    local_mac: ethernet::Mac,
    identification: u16,
}

impl KernelWire {
    pub fn new(peer_ip: [u8; 4], peer_mac: ethernet::Mac) -> Self {
        let local = crate::net::configuration();
        KernelWire {
            peer_ip,
            peer_mac,
            local_ip: local.address,
            local_mac: crate::net::mac_address(),
            identification: 1,
        }
    }

    fn next_identification(&mut self) -> u16 {
        self.identification = self.identification.wrapping_add(1);
        self.identification
    }
}

impl Wire for KernelWire {
    fn local_ip(&self) -> [u8; 4] {
        self.local_ip
    }

    fn now_ms(&mut self) -> u64 {
        crate::net::now_ms()
    }

    fn send(&mut self, protocol: u8, payload: &[u8]) -> bool {
        let identification = self.next_identification();
        let mut frame = Packet::new();
        let built = ethernet::write(
            &mut frame,
            self.peer_mac,
            self.local_mac,
            ethernet::ETHERTYPE_IPV4,
        ) && ipv4::write(
            &mut frame,
            self.local_ip,
            self.peer_ip,
            protocol,
            TTL,
            identification,
            payload.len(),
        ) && frame.push(payload)
            && frame.pad_to_min();
        built && crate::net::transmit_frame(frame.as_slice())
    }

    fn receive(&mut self, protocol: u8, out: &mut Vec<u8>) -> bool {
        let mut examined = 0usize;
        while examined < POLL_BATCH {
            examined += 1;
            let mut frame = Packet::new();
            match crate::net::receive_frame(&mut frame) {
                None => return false,
                Some(0) => continue,
                Some(_) => {}
            }
            let Ok((header, body)) = ethernet::payload(frame.as_slice()) else {
                continue;
            };
            if header.ethertype != ethernet::ETHERTYPE_IPV4 {
                continue;
            }
            let Ok((packet, payload)) = ipv4::parse(body) else {
                continue;
            };
            if packet.protocol != protocol || packet.source != self.peer_ip {
                continue;
            }
            out.clear();
            out.extend_from_slice(payload);
            return true;
        }
        false
    }
}

/// Resolve `host` through the kernel resolver, including its TTL cache and the
/// server address from DHCP or the network configuration. A dotted-decimal
/// literal is returned without a lookup.
pub fn resolve(host: &str) -> Result<[u8; 4], crate::net::dns::DnsError> {
    if let Some(ip) = ipv4::parse_text(host) {
        return Ok(ip);
    }
    crate::net::dns::resolve4(host)
}
