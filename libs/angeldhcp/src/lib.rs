//! ANGEL DHCP — the DISCOVER/OFFER/REQUEST/ACK codec and its state machine.
//!
//! The crate knows nothing about a NIC, a clock or a socket. It builds the
//! messages a client has to send, reads the replies it has to receive, and keeps
//! an exchange in one [`Client`] that only ever moves forward on an input it was
//! given: a packet, or a deadline. `kernel/src/net/dhcp.rs` owns the device, the
//! timers and the poll loop, so the exchange itself can be driven and asserted
//! in a host test.
//!
//! Scope: one lease at a time, the four-message initial exchange with the
//! 1 s / 2 s / 4 s retry schedule, and the unicast renewal at half the lease
//! time (RFC 2131 §4.3.2). There is no release, decline or INFORM; every reply
//! that is not part of the exchange is ignored. The rules that matter here are
//! RFC 2131 §4.3.1 and §4.3.2 (the four steps and renewal), RFC 2132 (the
//! options) and RFC 951 (the 300-octet minimum message).
//!
//! The crate is `no_std` and dependency-free, and contains no `unsafe` block.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

pub type Mac = [u8; 6];
pub type Ipv4 = [u8; 4];

/// Client port, the one a server reply is addressed to.
pub const CLIENT_PORT: u16 = 68;
/// Server port, the one a client message is addressed to.
pub const SERVER_PORT: u16 = 67;

/// Fixed BOOTP part before the magic cookie.
pub const FIXED_LEN: usize = 236;
pub const COOKIE_LEN: usize = 4;
/// Header plus cookie: the first byte an option can occupy.
pub const HEADER_LEN: usize = FIXED_LEN + COOKIE_LEN;
/// RFC 951 minimum message length. Short options are followed by padding.
pub const MIN_MESSAGE: usize = 300;

/// Most DNS servers kept from option 6.
pub const MAX_DNS_SERVERS: usize = 4;

pub const BOOTREQUEST: u8 = 1;
pub const BOOTREPLY: u8 = 2;
pub const HTYPE_ETHERNET: u8 = 1;
pub const HLEN_ETHERNET: u8 = 6;
/// Broadcast flag. Set while the client has no address to receive a unicast
/// reply on; clear in the renewal request, which is unicast.
pub const FLAG_BROADCAST: u16 = 0x8000;

pub const MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];

pub const OPTION_PAD: u8 = 0;
pub const OPTION_SUBNET_MASK: u8 = 1;
pub const OPTION_ROUTER: u8 = 3;
pub const OPTION_DOMAIN_NAME_SERVER: u8 = 6;
pub const OPTION_HOST_NAME: u8 = 12;
pub const OPTION_REQUESTED_ADDRESS: u8 = 50;
pub const OPTION_LEASE_TIME: u8 = 51;
pub const OPTION_MESSAGE_TYPE: u8 = 53;
pub const OPTION_SERVER_IDENTIFIER: u8 = 54;
pub const OPTION_PARAMETER_LIST: u8 = 55;
pub const OPTION_END: u8 = 255;

/// Options the client asks for, in the order it asks for them.
pub const PARAMETER_LIST: [u8; 4] = [
    OPTION_SUBNET_MASK,
    OPTION_ROUTER,
    OPTION_DOMAIN_NAME_SERVER,
    OPTION_LEASE_TIME,
];

/// Wait for a reply on each attempt. A retry doubles the wait: 1 s, 2 s, 4 s.
pub const RETRY_TIMEOUTS_MS: [u64; 3] = [1_000, 2_000, 4_000];
/// Number of sends one exchange may make before it times out.
pub const MAX_ATTEMPTS: u8 = RETRY_TIMEOUTS_MS.len() as u8;
/// Whole budget for one exchange: the sum of the three waits.
pub const TOTAL_TIMEOUT_MS: u64 = RETRY_TIMEOUTS_MS[0] + RETRY_TIMEOUTS_MS[1] + RETRY_TIMEOUTS_MS[2];

/// Wait for reply attempt `attempt`, counting from zero. Past the last entry
/// the schedule stays at the longest wait.
pub fn attempt_timeout_ms(attempt: u8) -> u64 {
    let index = (attempt as usize).min(RETRY_TIMEOUTS_MS.len() - 1);
    RETRY_TIMEOUTS_MS[index]
}

/// DHCP message type (option 53).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Discover,
    Offer,
    Request,
    Decline,
    Ack,
    Nak,
    Release,
    Inform,
    Unknown(u8),
}

impl Kind {
    pub fn code(self) -> u8 {
        match self {
            Kind::Discover => 1,
            Kind::Offer => 2,
            Kind::Request => 3,
            Kind::Decline => 4,
            Kind::Ack => 5,
            Kind::Nak => 6,
            Kind::Release => 7,
            Kind::Inform => 8,
            Kind::Unknown(code) => code,
        }
    }

    pub fn from_code(code: u8) -> Kind {
        match code {
            1 => Kind::Discover,
            2 => Kind::Offer,
            3 => Kind::Request,
            4 => Kind::Decline,
            5 => Kind::Ack,
            6 => Kind::Nak,
            7 => Kind::Release,
            8 => Kind::Inform,
            other => Kind::Unknown(other),
        }
    }
}

/// A refusal, always with a reason a human can read in the boot log.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// Shorter than the 240-byte fixed part and cookie.
    Truncated,
    /// The cookie at offset 236 is not 99.130.83.99.
    BadCookie,
    /// An option length runs past the last byte of the packet.
    OptionOverrun,
    /// The message is not a server reply.
    NotAReply,
    /// No option 53, so the message has no type.
    NoMessageType,
    /// The reply belongs to another transaction.
    WrongTransaction,
    /// An OFFER or ACK without option 54, so the server cannot be addressed.
    NoServerIdentifier,
    /// An OFFER or ACK with a zero `yiaddr`.
    NoAddress,
    /// The callers buffer cannot hold the message.
    BufferTooSmall,
    /// The frame could not be handed to the adapter.
    Transmit,
    /// The deadline passed while waiting for a reply.
    Timeout,
    /// The server refused the request with a NAK.
    Nak,
}

impl Error {
    /// One stable sentence per reason; the kernel prints it once and boots on.
    pub fn as_str(self) -> &'static str {
        match self {
            Error::Truncated => "message shorter than the DHCP header",
            Error::BadCookie => "DHCP magic cookie missing",
            Error::OptionOverrun => "DHCP option runs past the end of the packet",
            Error::NotAReply => "message is not a server reply",
            Error::NoMessageType => "DHCP message type option missing",
            Error::WrongTransaction => "reply carries another transaction id",
            Error::NoServerIdentifier => "server identifier option missing",
            Error::NoAddress => "reply carries no usable address",
            Error::BufferTooSmall => "buffer too small for the DHCP message",
            Error::Transmit => "frame could not be sent",
            Error::Timeout => "no reply before the deadline",
            Error::Nak => "server refused the request with a NAK",
        }
    }
}

/// Where the mask that the lease carries came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MaskSource {
    /// Option 1 was present and is used as is.
    Option,
    /// Option 1 was absent; the class default of the offered address is used.
    ClassDefault,
}

/// What the stack needs from a bound lease.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Lease {
    pub address: Ipv4,
    pub mask: Ipv4,
    pub mask_source: MaskSource,
    /// Prefix length taken from `mask`.
    pub prefix: u8,
    pub gateway: Option<Ipv4>,
    /// Servers from option 6, in the order the server listed them.
    pub dns_servers: [Ipv4; MAX_DNS_SERVERS],
    pub dns_count: u8,
    pub lease_seconds: u32,
    pub server: Ipv4,
}

impl Lease {
    /// First DNS server from option 6, or `None` when the reply had no option 6.
    pub fn dns_first(&self) -> Option<Ipv4> {
        if self.dns_count == 0 {
            None
        } else {
            Some(self.dns_servers[0])
        }
    }

    /// RFC 2131 T1: half the lease time, in milliseconds. A zero lease is
    /// treated as no lease and `0xFFFF_FFFF` as infinite; both return `None`.
    pub fn renew_after_ms(&self) -> Option<u64> {
        if self.lease_seconds == 0 || self.lease_seconds == u32::MAX {
            return None;
        }
        Some(self.lease_seconds as u64 * 500)
    }
}

/// Address class default mask (RFC 791 §3.2). Used when a server sends no
/// option 1, so the stack has a prefix instead of a zero mask.
pub fn class_default_mask(address: Ipv4) -> Ipv4 {
    if address[0] < 128 {
        [255, 0, 0, 0]
    } else if address[0] < 192 {
        [255, 255, 0, 0]
    } else {
        [255, 255, 255, 0]
    }
}

/// Prefix length from a netmask: the number of leading one bits.
pub fn prefix_of(mask: Ipv4) -> u8 {
    let mut bits = 0u8;
    for byte in mask {
        let ones = byte.leading_ones() as u8;
        bits += ones;
        if ones != 8 {
            break;
        }
    }
    bits
}

/// A parsed server reply. Every field is optional except the type, the
/// transaction id and the offered address, which are what the exchange needs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reply {
    pub kind: Kind,
    pub transaction: u32,
    pub your_address: Ipv4,
    pub server: Option<Ipv4>,
    pub lease_seconds: u32,
    pub subnet_mask: Option<Ipv4>,
    pub router: Option<Ipv4>,
    pub dns_servers: [Ipv4; MAX_DNS_SERVERS],
    pub dns_count: u8,
}

impl Reply {
    /// First DNS server from option 6, or `None` when the reply had no option 6.
    pub fn dns_first(&self) -> Option<Ipv4> {
        if self.dns_count == 0 {
            None
        } else {
            Some(self.dns_servers[0])
        }
    }

    /// Turn an OFFER or ACK into the values the stack stores. A missing option 1
    /// is replaced by the class default of the offered address and reported
    /// through [`Lease::mask_source`].
    pub fn lease(self) -> Result<Lease, Error> {
        let server = match self.server {
            Some(server) => server,
            None => return Err(Error::NoServerIdentifier),
        };
        if self.your_address == [0, 0, 0, 0] {
            return Err(Error::NoAddress);
        }
        let (mask, mask_source) = match self.subnet_mask {
            Some(mask) => (mask, MaskSource::Option),
            None => (class_default_mask(self.your_address), MaskSource::ClassDefault),
        };
        Ok(Lease {
            address: self.your_address,
            mask,
            mask_source,
            prefix: prefix_of(mask),
            gateway: self.router,
            dns_servers: self.dns_servers,
            dns_count: self.dns_count,
            lease_seconds: self.lease_seconds,
            server,
        })
    }
}

fn ipv4_at(bytes: &[u8], offset: usize) -> Ipv4 {
    let mut ip = [0u8; 4];
    ip.copy_from_slice(&bytes[offset..offset + 4]);
    ip
}

/// Parse a server reply. The option walk stops at the `255` end marker and
/// refuses a length that would run past the packet, so a truncated or hostile
/// message can never be read as a short valid one.
pub fn parse(packet: &[u8]) -> Result<Reply, Error> {
    if packet.len() < HEADER_LEN {
        return Err(Error::Truncated);
    }
    if packet[FIXED_LEN..HEADER_LEN] != MAGIC_COOKIE {
        return Err(Error::BadCookie);
    }
    if packet[0] != BOOTREPLY {
        return Err(Error::NotAReply);
    }
    let mut reply = Reply {
        kind: Kind::Unknown(0),
        transaction: u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]),
        your_address: ipv4_at(packet, 16),
        server: None,
        lease_seconds: 0,
        subnet_mask: None,
        router: None,
        dns_servers: [[0; 4]; MAX_DNS_SERVERS],
        dns_count: 0,
    };
    let mut seen_type = false;
    let mut index = HEADER_LEN;
    while index < packet.len() {
        let code = packet[index];
        index += 1;
        if code == OPTION_END {
            break;
        }
        if code == OPTION_PAD {
            continue;
        }
        if index >= packet.len() {
            return Err(Error::OptionOverrun);
        }
        let length = packet[index] as usize;
        index += 1;
        if length > packet.len() - index {
            return Err(Error::OptionOverrun);
        }
        let value = &packet[index..index + length];
        match code {
            OPTION_MESSAGE_TYPE => {
                if length == 1 {
                    reply.kind = Kind::from_code(value[0]);
                    seen_type = true;
                }
            }
            OPTION_SERVER_IDENTIFIER => {
                if length == 4 {
                    reply.server = Some(ipv4_at(value, 0));
                }
            }
            OPTION_LEASE_TIME => {
                if length == 4 {
                    reply.lease_seconds =
                        u32::from_be_bytes([value[0], value[1], value[2], value[3]]);
                }
            }
            OPTION_SUBNET_MASK => {
                if length == 4 {
                    reply.subnet_mask = Some(ipv4_at(value, 0));
                }
            }
            OPTION_ROUTER => {
                if length >= 4 {
                    reply.router = Some(ipv4_at(value, 0));
                }
            }
            OPTION_DOMAIN_NAME_SERVER => {
                let count = (length / 4).min(MAX_DNS_SERVERS);
                reply.dns_servers = [[0; 4]; MAX_DNS_SERVERS];
                for slot in 0..count {
                    reply.dns_servers[slot] = ipv4_at(value, slot * 4);
                }
                reply.dns_count = count as u8;
            }
            _ => {}
        }
        index += length;
    }
    if !seen_type {
        return Err(Error::NoMessageType);
    }
    Ok(reply)
}

struct Writer<'a> {
    bytes: &'a mut [u8],
    len: usize,
}

impl<'a> Writer<'a> {
    fn new(bytes: &'a mut [u8]) -> Self {
        Writer { bytes, len: 0 }
    }

    fn push(&mut self, value: &[u8]) -> Result<(), Error> {
        if value.len() > self.bytes.len() - self.len {
            return Err(Error::BufferTooSmall);
        }
        self.bytes[self.len..self.len + value.len()].copy_from_slice(value);
        self.len += value.len();
        Ok(())
    }

    fn u8(&mut self, value: u8) -> Result<(), Error> {
        self.push(&[value])
    }

    fn u16(&mut self, value: u16) -> Result<(), Error> {
        self.push(&value.to_be_bytes())
    }

    fn u32(&mut self, value: u32) -> Result<(), Error> {
        self.push(&value.to_be_bytes())
    }

    fn zeros(&mut self, count: usize) -> Result<(), Error> {
        for _ in 0..count {
            self.u8(0)?;
        }
        Ok(())
    }

    fn option(&mut self, code: u8, value: &[u8]) -> Result<(), Error> {
        self.u8(code)?;
        self.u8(value.len() as u8)?;
        self.push(value)
    }

    /// Pad the message with the end marker and zeros up to the RFC 951 minimum.
    fn finish(&mut self) -> Result<usize, Error> {
        self.u8(OPTION_END)?;
        while self.len < MIN_MESSAGE {
            self.u8(0)?;
        }
        Ok(self.len)
    }
}

fn write_header<'a>(
    out: &'a mut [u8],
    kind: Kind,
    client: Mac,
    transaction: u32,
    host: Option<&str>,
    ciaddr: Ipv4,
    broadcast: bool,
) -> Result<Writer<'a>, Error> {
    if out.len() < MIN_MESSAGE {
        return Err(Error::BufferTooSmall);
    }
    let mut writer = Writer::new(out);
    writer.u8(BOOTREQUEST)?;
    writer.u8(HTYPE_ETHERNET)?;
    writer.u8(HLEN_ETHERNET)?;
    writer.u8(0)?; // hops
    writer.u32(transaction)?;
    writer.u16(0)?; // seconds since the exchange started
    writer.u16(if broadcast { FLAG_BROADCAST } else { 0 })?;
    writer.push(&ciaddr)?;
    writer.zeros(12)?; // yiaddr, siaddr, giaddr
    writer.push(&client)?;
    writer.zeros(10)?; // client hardware address padding
    writer.zeros(64)?; // server name
    writer.zeros(128)?; // boot file name
    writer.push(&MAGIC_COOKIE)?;
    writer.option(OPTION_MESSAGE_TYPE, &[kind.code()])?;
    if let Some(host) = host {
        // Option 12 is a plain byte string; an empty or oversize name is skipped
        // rather than sent as a truncated one.
        if !host.is_empty() && host.len() <= 64 {
            writer.option(OPTION_HOST_NAME, host.as_bytes())?;
        }
    }
    Ok(writer)
}

/// Build a DISCOVER. Returns the message length, which is never below
/// [`MIN_MESSAGE`].
pub fn write_discover(
    out: &mut [u8],
    client: Mac,
    transaction: u32,
    host: Option<&str>,
) -> Result<usize, Error> {
    let mut writer = write_header(
        out,
        Kind::Discover,
        client,
        transaction,
        host,
        [0; 4],
        true,
    )?;
    writer.option(OPTION_PARAMETER_LIST, &PARAMETER_LIST)?;
    writer.finish()
}

/// Build the broadcast REQUEST for the address a server offered. `server` is
/// option 54 from that OFFER and `requested` is its `yiaddr`; both are echoed so
/// a second server cannot answer for a lease it did not offer.
pub fn write_request(
    out: &mut [u8],
    client: Mac,
    transaction: u32,
    requested: Ipv4,
    server: Ipv4,
    host: Option<&str>,
) -> Result<usize, Error> {
    let mut writer = write_header(out, Kind::Request, client, transaction, host, [0; 4], true)?;
    writer.option(OPTION_REQUESTED_ADDRESS, &requested)?;
    writer.option(OPTION_SERVER_IDENTIFIER, &server)?;
    writer.option(OPTION_PARAMETER_LIST, &PARAMETER_LIST)?;
    writer.finish()
}

/// Build the unicast REQUEST sent when the lease reaches half its time
/// (RFC 2131 §4.3.2, RENEWING state). `ciaddr` is the address the client
/// already owns; option 50 and option 54 are omitted and the broadcast flag is
/// clear, so the server answers to that unicast address.
pub fn write_renew(
    out: &mut [u8],
    client: Mac,
    transaction: u32,
    ciaddr: Ipv4,
    host: Option<&str>,
) -> Result<usize, Error> {
    let mut writer = write_header(out, Kind::Request, client, transaction, host, ciaddr, false)?;
    writer.option(OPTION_PARAMETER_LIST, &PARAMETER_LIST)?;
    writer.finish()
}

/// Which step the client is in. The exchange only moves forward.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// DISCOVER sent, OFFER expected.
    Discover,
    /// OFFER read, REQUEST sent, ACK expected.
    Request,
    /// ACK read, lease held.
    Bound,
    /// Renewal REQUEST sent, ACK expected.
    Renewing,
}

/// What the caller has to do next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    SendDiscover {
        transaction: u32,
        retry: bool,
    },
    SendRequest {
        transaction: u32,
        requested: Ipv4,
        server: Ipv4,
        retry: bool,
    },
    SendRenew {
        transaction: u32,
        address: Ipv4,
        server: Ipv4,
        retry: bool,
    },
    Complete(Lease),
    Failed(Error),
    /// The input was not part of this exchange: another transaction, another
    /// message type, a NAK for another client, or a malformed packet. Waiting
    /// continues with the same deadline.
    Ignore,
}

/// One DHCP exchange: one transaction id, DISCOVER/OFFER/REQUEST/ACK or the
/// renewal REQUEST/ACK, with backoff retries.
pub struct Client {
    transaction: u32,
    phase: Phase,
    offered: Ipv4,
    server: Ipv4,
    sent: u8,
    received: u8,
    attempt: u8,
    retried: bool,
    lease: Option<Lease>,
}

impl Client {
    pub fn new(transaction: u32) -> Self {
        Client {
            transaction,
            phase: Phase::Discover,
            offered: [0; 4],
            server: [0; 4],
            sent: 0,
            received: 0,
            attempt: 0,
            retried: false,
            lease: None,
        }
    }

    pub fn transaction(&self) -> u32 {
        self.transaction
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Messages sent so far. Two when the initial lease is bound.
    pub fn sent(&self) -> u8 {
        self.sent
    }

    /// Messages read so far. Two when the initial lease is bound.
    pub fn received(&self) -> u8 {
        self.received
    }

    /// Retries spent on this exchange: 0 for the first attempt, then 1 and 2.
    pub fn attempt(&self) -> u8 {
        self.attempt
    }

    /// Wait to give the current attempt before it is retried.
    pub fn timeout_ms(&self) -> u64 {
        attempt_timeout_ms(self.attempt)
    }

    pub fn lease(&self) -> Option<Lease> {
        self.lease
    }

    /// Start the exchange: the DISCOVER to send.
    pub fn begin(&mut self) -> Step {
        self.phase = Phase::Discover;
        self.attempt = 0;
        self.retried = false;
        self.sent += 1;
        Step::SendDiscover {
            transaction: self.transaction,
            retry: false,
        }
    }

    /// Start a renewal for a bound lease: the unicast REQUEST to send.
    pub fn begin_renew(&mut self, lease: Lease) -> Step {
        self.phase = Phase::Renewing;
        self.offered = lease.address;
        self.server = lease.server;
        self.lease = Some(lease);
        self.attempt = 0;
        self.retried = false;
        self.sent += 1;
        Step::SendRenew {
            transaction: self.transaction,
            address: self.offered,
            server: self.server,
            retry: false,
        }
    }

    /// A packet arrived. A reply from another transaction, another message type
    /// or with a malformed body is ignored; it never ends the exchange.
    pub fn on_packet(&mut self, packet: &[u8]) -> Step {
        let reply = match parse(packet) {
            Ok(reply) => reply,
            Err(_) => return Step::Ignore,
        };
        if reply.transaction != self.transaction {
            return Step::Ignore;
        }
        match (self.phase, reply.kind) {
            (Phase::Discover, Kind::Offer) => {
                let lease = match reply.lease() {
                    Ok(lease) => lease,
                    Err(_) => return Step::Ignore,
                };
                self.offered = lease.address;
                self.server = lease.server;
                self.phase = Phase::Request;
                self.received += 1;
                self.sent += 1;
                Step::SendRequest {
                    transaction: self.transaction,
                    requested: self.offered,
                    server: self.server,
                    retry: self.retried,
                }
            }
            (Phase::Request, Kind::Ack) => {
                let lease = match reply.lease() {
                    Ok(lease) => lease,
                    Err(_) => return Step::Ignore,
                };
                self.received += 1;
                self.phase = Phase::Bound;
                self.lease = Some(lease);
                Step::Complete(lease)
            }
            (Phase::Renewing, Kind::Ack) => {
                // A renewal ACK from the same server may omit option 54; the
                // server and address of the bound lease are already known.
                let mut reply = reply;
                if reply.server.is_none() {
                    reply.server = Some(self.server);
                }
                if reply.your_address == [0, 0, 0, 0] {
                    reply.your_address = self.offered;
                }
                let lease = match reply.lease() {
                    Ok(lease) => lease,
                    Err(_) => return Step::Ignore,
                };
                self.received += 1;
                self.phase = Phase::Bound;
                self.lease = Some(lease);
                Step::Complete(lease)
            }
            (Phase::Discover, Kind::Nak)
            | (Phase::Request, Kind::Nak)
            | (Phase::Renewing, Kind::Nak) => {
                self.received += 1;
                Step::Failed(Error::Nak)
            }
            _ => Step::Ignore,
        }
    }

    /// The deadline passed while waiting for a reply. Every waiting step ends
    /// the same way: one clear error, and the caller decides whether to spend a
    /// retry. A bound lease has nothing to wait for.
    pub fn on_deadline(&mut self) -> Step {
        match self.phase {
            Phase::Discover | Phase::Request | Phase::Renewing => Step::Failed(Error::Timeout),
            Phase::Bound => Step::Ignore,
        }
    }

    /// Spend the next retry. The wait doubles each time (1 s, 2 s, 4 s); once
    /// the schedule is used up the exchange ends in `Failed(Timeout)`. The
    /// transaction id stays the same, so a late reply to the first attempt is
    /// still recognised.
    pub fn retry(&mut self) -> Step {
        if self.phase == Phase::Bound {
            return Step::Ignore;
        }
        if self.attempt as usize + 1 >= RETRY_TIMEOUTS_MS.len() {
            return Step::Failed(Error::Timeout);
        }
        self.attempt += 1;
        self.retried = true;
        match self.phase {
            Phase::Renewing => {
                self.sent += 1;
                Step::SendRenew {
                    transaction: self.transaction,
                    address: self.offered,
                    server: self.server,
                    retry: true,
                }
            }
            _ => {
                self.phase = Phase::Discover;
                self.offered = [0; 4];
                self.server = [0; 4];
                self.lease = None;
                self.sent += 1;
                Step::SendDiscover {
                    transaction: self.transaction,
                    retry: true,
                }
            }
        }
    }

    pub fn has_retried(&self) -> bool {
        self.retried
    }
}

#[cfg(test)]
mod tests;
