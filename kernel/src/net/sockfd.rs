//! ANGEL NET SOCKFD — the kernel side of the socket interface.
//!
//! This file is where the network meets the descriptor layer. `syscall.rs`
//! allocates a descriptor number, stores the socket id this module returns, and
//! passes that id back on every later call. Nothing here indexes a process file
//! table, and the descriptor layer does not need to know what a socket id means
//! beyond keeping the two tables apart.
//!
//! Every entry point takes the table lock for one short operation and drops it
//! before transmitting, sleeping or polling. That ordering matters: the receive
//! path delivers into the same table, so a lock held across `poll` would
//! deadlock. A blocked read or accept sleeps through `crate::sched::sleep_ms`
//! and checks its deadline on every wake-up, so it never spins a core and never
//! waits without a timeout.

use alloc::vec::Vec;

use crate::sync::SpinLock;

use super::ipv4::Ipv4;
use super::packet::Packet;
use super::socket::{self, Endpoint, Error, Send, SocketTable};
use super::tcp::{self, Outgoing};
use super::{ethernet, ipv4, udp};

/// Locked socket table. One short operation per acquisition.
static TABLE: SpinLock<SocketTable> = SpinLock::new(SocketTable::new());

/// Wake-up period of a blocked call. One millisecond keeps the timer efficient
/// while a peer segment still arrives within a tick of the driver.
const WAKE_MS: u64 = 1;
/// Budget for resolving a peer that is not yet in the ARP cache.
const ARP_BUDGET_MS: u64 = 250;
/// Upper bound for a blocking call's own timeout.
pub const TIMEOUT_MAX_MS: u64 = 30_000;

pub fn init() {
    let config = *super::CONFIG.lock();
    TABLE.lock().set_local(config.address);
}

/// Current socket counts, for the boot line and the shell.
pub fn report() -> (usize, usize, usize) {
    let table = TABLE.lock();
    (table.udp_count(), table.tcp_count(), table.listening_count())
}

fn deadline_after(timeout_ms: u64) -> u64 {
    super::now_ms().saturating_add(timeout_ms.min(TIMEOUT_MAX_MS))
}

fn peer_mac(address: Ipv4) -> Option<super::Mac> {
    if let Some(mac) = super::CACHE.lock().lookup(address, super::now_ms()) {
        return Some(mac);
    }
    // The peer's MAC is normally learned from the frame that carried the
    // segment being answered. A fresh attempt has no such frame, so resolve it
    // with a bounded budget instead of dropping the reply.
    super::resolve(address, ARP_BUDGET_MS)
}

fn send_segment(segment: &Outgoing) -> bool {
    let source = super::configuration().address;
    let Some(mac) = peer_mac(segment.remote_ip) else {
        return false;
    };
    let mut body = Packet::new();
    if !tcp::write_segment(&mut body, source, segment) {
        return false;
    }
    let mut frame = Packet::new();
    let built = ethernet::write(&mut frame, mac, super::our_mac(), ethernet::ETHERTYPE_IPV4)
        && ipv4::write(
            &mut frame,
            source,
            segment.remote_ip,
            tcp::PROTOC_TCP,
            super::IP_TTL,
            super::next_identification(),
            body.len(),
        )
        && frame.push(body.as_slice())
        && frame.pad_to_min();
    built && super::send(frame.as_slice())
}

fn send_datagram(local_port: u16, remote: Endpoint, payload: &[u8]) -> bool {
    let source = super::configuration().address;
    let Some(mac) = peer_mac(remote.address) else {
        return false;
    };
    let mut body = Packet::new();
    if !udp::write(&mut body, source, remote.address, local_port, remote.port, payload) {
        return false;
    }
    let mut frame = Packet::new();
    let built = ethernet::write(&mut frame, mac, super::our_mac(), ethernet::ETHERTYPE_IPV4)
        && ipv4::write(
            &mut frame,
            source,
            remote.address,
            udp::PROTOC_UDP,
            super::IP_TTL,
            super::next_identification(),
            body.len(),
        )
        && frame.push(body.as_slice())
        && frame.pad_to_min();
    built && super::send(frame.as_slice())
}

fn transmit(segments: Vec<Outgoing>) {
    for segment in segments {
        let _ = send_segment(&segment);
    }
}

/// Retransmit and run the close timers of every socket. Called from the poll
/// loop, so timers advance whenever the stack is serviced.
pub fn service() {
    let actions = {
        let mut table = TABLE.lock();
        table.tick(super::now_ms())
    };
    transmit(actions);
}

pub fn socket(kind: u8) -> Result<u32, Error> {
    TABLE.lock().socket(kind)
}

pub fn bind(id: u32, port: u16) -> Result<u16, Error> {
    TABLE.lock().bind(id, port)
}

pub fn listen(id: u32, backlog: usize) -> Result<(), Error> {
    TABLE.lock().listen(id, backlog)
}

pub fn peer(id: u32) -> Option<Endpoint> {
    TABLE.lock().peer(id)
}

pub fn state(id: u32) -> Option<tcp::State> {
    TABLE.lock().state(id)
}

/// Active open. For UDP this only records the peer; for TCP it runs the
/// handshake and waits for SYN-ACK, a reset or the deadline.
pub fn connect(id: u32, address: Ipv4, port: u16, timeout_ms: u64) -> Result<(), Error> {
    let deadline = deadline_after(timeout_ms);
    let actions = {
        let mut table = TABLE.lock();
        table.connect(id, Endpoint::new(address, port), super::now_ms())?
    };
    if actions.is_empty() {
        // UDP: there is no handshake.
        return Ok(());
    }
    transmit(actions);
    loop {
        {
            let mut table = TABLE.lock();
            match table.state(id) {
                Some(tcp::State::Established) => return Ok(()),
                Some(tcp::State::Closed) => {
                    return match table.take_error(id) {
                        Some(error) => Err(error),
                        // Closed without a reported error: the peer refused.
                        None => Err(Error::Refused),
                    };
                }
                None => return Err(Error::InvalidSocket),
                _ => {}
            }
        }
        super::poll();
        service();
        if super::now_ms() >= deadline {
            return Err(Error::Timeout);
        }
        crate::sched::sleep_ms(WAKE_MS);
    }
}

/// Blocking accept. Returns the child socket id and its peer.
pub fn accept(id: u32, timeout_ms: u64) -> Result<(u32, Option<Endpoint>), Error> {
    let deadline = deadline_after(timeout_ms);
    loop {
        {
            let mut table = TABLE.lock();
            match table.accept(id) {
                Ok(child) => {
                    let peer = table.peer(child);
                    return Ok((child, peer));
                }
                Err(Error::WouldBlock) => {}
                Err(error) => return Err(error),
            }
        }
        super::poll();
        service();
        if super::now_ms() >= deadline {
            return Err(Error::Timeout);
        }
        crate::sched::sleep_ms(WAKE_MS);
    }
}

pub fn send(id: u32, data: &[u8]) -> Result<usize, Error> {
    let outcome = {
        let mut table = TABLE.lock();
        table.send(id, data, super::now_ms())?
    };
    match outcome {
        Send::Datagram {
            local_port,
            remote,
            payload,
        } => {
            let count = payload.len();
            if !send_datagram(local_port, remote, &payload) {
                return Err(Error::Timeout);
            }
            Ok(count)
        }
        Send::Segments(segments) => {
            let count: usize = segments.iter().map(|segment| segment.payload.len()).sum();
            transmit(segments);
            Ok(count)
        }
    }
}

/// Blocking receive. It polls the link, then sleeps until the next wake-up or
/// the deadline, so a slow peer costs no CPU.
pub fn recv(id: u32, buffer: &mut [u8], timeout_ms: u64) -> Result<usize, Error> {
    let deadline = deadline_after(timeout_ms);
    if buffer.is_empty() {
        return Err(Error::InvalidSocket);
    }
    loop {
        match TABLE.lock().try_recv(id, buffer) {
            Ok(count) => return Ok(count),
            Err(Error::WouldBlock) => {}
            Err(error) => return Err(error),
        }
        super::poll();
        if super::now_ms() >= deadline {
            return Err(Error::Timeout);
        }
        crate::sched::sleep_ms(WAKE_MS);
    }
}

pub fn close(id: u32) -> Result<(), Error> {
    let actions = {
        let mut table = TABLE.lock();
        table.close(id, super::now_ms())?
    };
    transmit(actions);
    Ok(())
}

/// Receive hooks called from the IPv4 demultiplexer.
pub fn on_udp(source: Ipv4, source_port: u16, destination_port: u16, payload: &[u8]) -> bool {
    TABLE
        .lock()
        .on_udp(destination_port, Endpoint::new(source, source_port), payload)
}

pub fn on_tcp(segment: &tcp::Segment) {
    let actions = {
        let mut table = TABLE.lock();
        table.on_tcp(segment, super::now_ms())
    };
    transmit(actions);
}

pub fn on_unreachable(source: Ipv4, destination_port: u16) {
    TABLE.lock().on_unreachable(source, destination_port);
}

/// Loopback of one real UDP datagram through the receive path. The frame is
/// built by the same writer the transmit path uses, then handed to the IPv4
/// demultiplexer, so the checksum and the port lookup are the production code.
/// This is what `net sock` reports and it needs no peer.
pub fn loopback_test() -> Result<usize, Error> {
    let id = socket(socket::KIND_UDP)?;
    let port = match bind(id, 7777) {
        Ok(port) => port,
        Err(error) => {
            let _ = close(id);
            return Err(error);
        }
    };
    let config = super::configuration();
    let peer: Ipv4 = [10, 0, 2, 2];
    let mut body = Packet::new();
    let built = udp::write(&mut body, peer, config.address, 9999, port, b"ANGEL");
    if !built {
        let _ = close(id);
        return Err(Error::MessageTooLong);
    }
    let injected = super::inject_ipv4(body.as_slice());
    let mut buffer = [0u8; 16];
    let count = TABLE.lock().try_recv(id, &mut buffer).unwrap_or(0);
    let matched = count == 5 && &buffer[..5] == b"ANGEL";
    let _ = close(id);
    if !injected || !matched {
        return Err(Error::InvalidSocket);
    }
    Ok(count)
}
