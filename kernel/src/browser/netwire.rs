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
//! for the peer is resolved before the first byte is sent, so a page transfer
//! does not need another one.

use super::dns;
use super::tcp::{self, Wire};
use crate::net::{e1000, ethernet, ipv4, packet::Packet};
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
            local_mac: e1000::mac(),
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
        built && e1000::transmit(frame.as_slice())
    }

    fn receive(&mut self, protocol: u8, out: &mut Vec<u8>) -> bool {
        let mut examined = 0usize;
        while examined < POLL_BATCH {
            examined += 1;
            let mut frame = Packet::new();
            match e1000::receive(&mut frame) {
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

/// Ask one resolver for `host`. The query goes to the QEMU user-mode resolver
/// first and to the configured gateway second, because a machine that sets a
/// gateway but no resolver still usually has a resolving gateway.
pub fn resolve(host: &str, budget_ms: u64) -> Result<[u8; 4], dns::DnsError> {
    if let Some(ip) = ipv4::parse_text(host) {
        return Ok(ip);
    }
    let configuration = crate::net::configuration();
    let servers = [dns::DEFAULT_SERVER, configuration.gateway];
    for index in 0..servers.len() {
        if index == 1 && servers[1] == servers[0] {
            continue;
        }
        let server = servers[index];
        if let Some(ip) = query(server, host, budget_ms) {
            return Ok(ip);
        }
    }
    Err(dns::DnsError::NoAddress)
}

fn query(server: [u8; 4], host: &str, budget_ms: u64) -> Option<[u8; 4]> {
    if !crate::net::ready() {
        return None;
    }
    let mac = crate::net::resolve(server, 1500)?;
    let id = (crate::net::now_ms() as u16) ^ 0x414E;
    let request = dns::build_query(host, id).ok()?;
    let local_port = 49152u16.wrapping_add((crate::net::now_ms() & 0x3FFF) as u16);
    let mut wire = KernelWire::new(server, mac);
    let answer = tcp::udp_exchange(
        &mut wire,
        server,
        dns::DEFAULT_PORT,
        local_port,
        &request,
        budget_ms,
        &|payload| dns::parse_address(payload, id).is_ok(),
    )
    .ok()?;
    dns::parse_address(&answer, id).ok()
}
