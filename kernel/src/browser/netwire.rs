//! ANGEL BROWSER NET — the transport the TCP client runs on.
//!
//! `kernel/src/net/` owns the e1000, ARP and IPv4. This adapter borrows them and
//! nothing else: frames leave through `e1000::transmit` with an IPv4 header
//! built by `ipv4::write`, and frames arrive straight from `e1000::receive`.
//! The stack's own dispatcher is not used, because it drops anything that is not
//! ICMP and its counters would count our TCP traffic as unsupported.
//!
//! Frames that are not for the open connection go to the dispatcher, and the
//! dispatcher keeps segments for this client that another thread took off the
//! ring (`net::take_stray`), so a page can load while the desktop is in use. `peer_mac` is the Ethernet destination:
//! the peer itself on the local subnet, or the gateway for a remote peer.

use super::tcp::Wire;
use crate::net::{ethernet, ipv4, packet::Packet};
use alloc::vec::Vec;

const TTL: u8 = 64;
/// Frames examined per `receive` call before giving the CPU back.
const POLL_BATCH: usize = 16;

/// Set to end the running browser transfer at its next look at the clock.
pub static CANCEL: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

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
        crate::net::keep_stray(true);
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

impl Drop for KernelWire {
    fn drop(&mut self) { crate::net::keep_stray(false); }
}

impl Wire for KernelWire {
    fn local_ip(&self) -> [u8; 4] {
        self.local_ip
    }

    fn now_ms(&mut self) -> u64 {
        // A cancelled transfer looks like one whose time is up.
        if CANCEL.load(core::sync::atomic::Ordering::Acquire) { return u64::MAX / 2; }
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
        if protocol == super::tcp::PROTO_TCP {
            if let Some(segment) = crate::net::take_stray(self.peer_ip) {
                *out = segment;
                return true;
            }
        }
        let mut examined = 0usize;
        while examined < POLL_BATCH {
            examined += 1;
            let mut frame = Packet::new();
            match crate::net::receive_frame(&mut frame) {
                None => {
                    // Let other threads run instead of asking the card again.
                    crate::sched::yield_now();
                    return false;
                }
                Some(0) => continue,
                Some(_) => {}
            }
            let Ok((header, body)) = ethernet::payload(frame.as_slice()) else {
                continue;
            };
            // Everything that is not for this connection still belongs to the
            // kernel stack: ARP questions, DNS answers, other sockets.
            if header.ethertype != ethernet::ETHERTYPE_IPV4 {
                crate::net::handle_frame(frame.as_slice());
                continue;
            }
            let Ok((packet, payload)) = ipv4::parse(body) else {
                continue;
            };
            if packet.protocol != protocol || packet.source != self.peer_ip {
                crate::net::handle_frame(frame.as_slice());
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
