//! ANGEL DHCP — the boot-time address request on top of the net stack.
//!
//! The exchange itself lives in `libs/angeldhcp`: the codec and the state
//! machine are driven by host tests there. This module owns what the library
//! must not: a DHCP message becomes a UDP datagram inside an IPv4 packet inside
//! an Ethernet frame, the frames go out through the e1000 driver, replies arrive
//! through the polled receive path, and every wait has a deadline.
//!
//! The client runs once at boot, only when the store has no static
//! configuration. It sends a DISCOVER, reads the OFFER, sends a REQUEST and
//! reads the ACK; if any step's deadline passes it spends one retry with the
//! same transaction id and a longer deadline, then reports one error and
//! returns. Worst case before it gives up is
//! `2 * STEP_TIMEOUT_MS + 2 * RETRY_STEP_TIMEOUT_MS` (6 s), so a network that is
//! not there delays the boot but never stops it.
//!
//! Renewal, release and decline are out of scope: the lease is used for the rest
//! of the session and no timer is armed.
//!
//! The UDP checksum is verified when the server sets one. A zero checksum means
//! the sender did not compute it, which IPv4 permits, and the transaction id and
//! option walk still guard the message.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use angeldhcp::{self, Lease, MaskSource, Step};

use super::ipv4::{self, Ipv4};
use super::packet::Packet;
use super::{ethernet, now_ms};
use crate::sync::SpinLock;

/// Longest DHCP message this slice accepts. A reply with the options the client
/// asks for is far shorter; the slot is fixed so no allocator runs here.
const MESSAGE_MAX: usize = 576;
const UDP_HEADER_LEN: usize = 8;
const UDP_TTL: u8 = 64;
/// Client port the reply must be addressed to.
const CLIENT_PORT: u16 = angeldhcp::CLIENT_PORT;
const SERVER_PORT: u16 = angeldhcp::SERVER_PORT;
/// Name the client asks the server to record. The kernel has no host name
/// setting of its own, so this is the name on the boot banner.
const HOST_NAME: &str = "angelos";

/// First-attempt wait per step. One second covers a server on the same segment
/// and leaves room for the emulated link to settle after bring-up.
pub const STEP_TIMEOUT_MS: u64 = 1000;
/// Retry wait per step, twice the first one. The total is still bounded.
pub const RETRY_STEP_TIMEOUT_MS: u64 = 2000;

struct Mailbox {
    bytes: [u8; MESSAGE_MAX],
    len: usize,
    pending: bool,
}

impl Mailbox {
    const fn new() -> Self {
        Mailbox {
            bytes: [0; MESSAGE_MAX],
            len: 0,
            pending: false,
        }
    }
}

/// The last DHCP message the receive path accepted. The client drains it once
/// per poll, so a burst of replies cannot grow a queue.
static MAILBOX: SpinLock<Mailbox> = SpinLock::new(Mailbox::new());

static SENT: AtomicU64 = AtomicU64::new(0);
static RECEIVED: AtomicU64 = AtomicU64::new(0);
static IGNORED: AtomicU64 = AtomicU64::new(0);
static INVALID_CHECKSUM: AtomicU64 = AtomicU64::new(0);

/// When the last lease was adopted, in the same milliseconds-from-boot unit as
/// [`super::now_ms`]. A zero age with `ADOPTED` false means no lease this boot.
static ADOPTED_MS: AtomicU64 = AtomicU64::new(0);
static ADOPTED: AtomicBool = AtomicBool::new(false);

/// What the boot path reports after one client run.
#[derive(Clone, Copy)]
pub struct Report {
    pub lease: Option<Lease>,
    pub attempts: u8,
    pub sent: u64,
    pub received: u64,
    pub ignored: u64,
    pub waited_ms: u64,
    pub error: &'static str,
}

impl Report {
    const fn skipped(reason: &'static str) -> Self {
        Report {
            lease: None,
            attempts: 0,
            sent: 0,
            received: 0,
            ignored: 0,
            waited_ms: 0,
            error: reason,
        }
    }
}

/// Verify the UDP checksum against the IPv4 pseudo-header. A stored value of
/// zero means "not computed", which IPv4 allows and this client accepts.
fn checksum_ok(header: &[u8], payload: &[u8], source: Ipv4, destination: Ipv4) -> bool {
    let stored = u16::from_be_bytes([header[6], header[7]]);
    if stored == 0 {
        return true;
    }
    if payload.len() > MESSAGE_MAX {
        return false;
    }
    let udp_len = UDP_HEADER_LEN + payload.len();
    let mut buffer = [0u8; 12 + UDP_HEADER_LEN + MESSAGE_MAX];
    buffer[0..4].copy_from_slice(&source);
    buffer[4..8].copy_from_slice(&destination);
    buffer[8] = 0;
    buffer[9] = ipv4::PROTOC_UDP;
    buffer[10..12].copy_from_slice(&(udp_len as u16).to_be_bytes());
    buffer[12..12 + UDP_HEADER_LEN].copy_from_slice(header);
    buffer[12 + UDP_HEADER_LEN..12 + udp_len].copy_from_slice(payload);
    ipv4::checksum(&buffer[..12 + udp_len]) == 0
}

/// Take one UDP datagram from the IPv4 path. Only a server-to-client DHCP
/// message is kept; everything else is counted and dropped.
pub fn handle_datagram(body: &[u8], source: Ipv4, destination: Ipv4) {
    if body.len() < UDP_HEADER_LEN {
        IGNORED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let source_port = u16::from_be_bytes([body[0], body[1]]);
    let destination_port = u16::from_be_bytes([body[2], body[3]]);
    let length = u16::from_be_bytes([body[4], body[5]]) as usize;
    if source_port != SERVER_PORT || destination_port != CLIENT_PORT {
        IGNORED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if length < UDP_HEADER_LEN || length > body.len() {
        IGNORED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let header = &body[..UDP_HEADER_LEN];
    let payload = &body[UDP_HEADER_LEN..length];
    if !checksum_ok(header, payload, source, destination) {
        INVALID_CHECKSUM.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if payload.len() > MESSAGE_MAX {
        IGNORED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let mut mailbox = MAILBOX.lock();
    mailbox.bytes[..payload.len()].copy_from_slice(payload);
    mailbox.len = payload.len();
    mailbox.pending = true;
    RECEIVED.fetch_add(1, Ordering::Relaxed);
}

fn take_message(buffer: &mut [u8; MESSAGE_MAX]) -> Option<usize> {
    let mut mailbox = MAILBOX.lock();
    if !mailbox.pending {
        return None;
    }
    mailbox.pending = false;
    let len = mailbox.len;
    buffer[..len].copy_from_slice(&mailbox.bytes[..len]);
    Some(len)
}

fn discard_message() {
    let mut mailbox = MAILBOX.lock();
    mailbox.pending = false;
    mailbox.len = 0;
}

/// One transaction id per run, mixed from the TSC so two boots on the same
/// machine do not look like the same exchange.
fn transaction() -> u32 {
    (super::now_us() as u32) ^ 0x414E_0000
}

/// Build and send the frame for one step. Broadcast MAC, broadcast destination
/// address, source address 0.0.0.0: the machine has no address yet.
fn transmit(step: &Step) -> bool {
    let mut message = [0u8; 320];
    let length = match *step {
        Step::SendDiscover { transaction, .. } => angeldhcp::write_discover(
            &mut message,
            super::our_mac(),
            transaction,
            Some(HOST_NAME),
        ),
        Step::SendRequest {
            transaction,
            requested,
            server,
            ..
        } => angeldhcp::write_request(
            &mut message,
            super::our_mac(),
            transaction,
            requested,
            server,
            Some(HOST_NAME),
        ),
        _ => return false,
    };
    let length = match length {
        Ok(length) => length,
        Err(_) => return false,
    };
    let udp_len = UDP_HEADER_LEN + length;
    let mut frame = Packet::new();
    let built = ethernet::write(
        &mut frame,
        ethernet::BROADCAST,
        super::our_mac(),
        ethernet::ETHERTYPE_IPV4,
    ) && ipv4::write(
        &mut frame,
        [0, 0, 0, 0],
        [255, 255, 255, 255],
        ipv4::PROTOC_UDP,
        UDP_TTL,
        super::next_identification(),
        udp_len,
    ) && frame.push_u16_be(CLIENT_PORT)
        && frame.push_u16_be(SERVER_PORT)
        && frame.push_u16_be(udp_len as u16)
        && frame.push_u16_be(0)
        && frame.push(&message[..length])
        && frame.pad_to_min();
    if !built {
        return false;
    }
    SENT.fetch_add(1, Ordering::Relaxed);
    super::send(frame.as_slice())
}

/// Drive one attempt: send the first step, then wait for the reply the state
/// machine expects, with a deadline on every wait.
fn run(
    client: &mut angeldhcp::Client,
    mut step: Step,
    step_timeout_ms: u64,
) -> Result<Lease, angeldhcp::Error> {
    let mut message = [0u8; MESSAGE_MAX];
    loop {
        match step {
            Step::Complete(lease) => return Ok(lease),
            Step::Failed(error) => return Err(error),
            Step::Ignore => return Err(angeldhcp::Error::Timeout),
            _ => {}
        }
        if !transmit(&step) {
            return Err(angeldhcp::Error::Transmit);
        }
        let deadline = now_ms().saturating_add(step_timeout_ms);
        loop {
            let _ = super::poll();
            if let Some(len) = take_message(&mut message) {
                step = client.on_packet(&message[..len]);
                if step != Step::Ignore {
                    break;
                }
            }
            if now_ms() >= deadline {
                step = client.on_deadline();
                break;
            }
            core::hint::spin_loop();
        }
    }
}

/// Hand the lease to the one configuration store, so ARP, IPv4 and the boot
/// probe all read the same address. A lease without a router keeps the gateway
/// that was configured before; a lease without a DNS server keeps the previous
/// one, and `Config.dns` holds one `Ipv4` either way.
fn adopt(lease: Lease) -> super::Config {
    let current = super::configuration();
    let config = super::Config {
        address: lease.address,
        prefix: lease.prefix,
        gateway: lease.gateway.unwrap_or(current.gateway),
        dns: lease.dns.unwrap_or(current.dns),
        source: "dhcp",
    };
    // Record when the lease was taken before the flag turns it visible, so a
    // reader never sees an age counted from an older lease.
    ADOPTED_MS.store(super::now_ms(), Ordering::Relaxed);
    ADOPTED.store(true, Ordering::Relaxed);
    super::adopt(config)
}

/// Age of the lease this boot adopted, in milliseconds, or `None` when no lease
/// was taken since the last boot.
pub fn lease_age_ms() -> Option<u64> {
    if !ADOPTED.load(Ordering::Relaxed) {
        return None;
    }
    Some(super::now_ms().saturating_sub(ADOPTED_MS.load(Ordering::Relaxed)))
}

/// A `0.0.0.0` resolver address is what disables DNS in `config.rs`, so the
/// boot line shows it as a dash instead of an address.
fn dns_text(value: Ipv4) -> alloc::string::String {
    if value == [0, 0, 0, 0] {
        alloc::string::String::from("-")
    } else {
        super::ip_text(value)
    }
}

/// Run the client once and report. Called from the boot path after the adapter
/// is up; a machine without a NIC, or one with a static configuration, gets a
/// report with no network traffic at all.
pub fn boot() -> Report {
    if !super::ready() {
        return Report::skipped("no adapter");
    }
    let config = super::configuration();
    if config.source != "default" {
        return Report::skipped("static configuration in use");
    }
    discard_message();
    let started = now_ms();
    let mut client = angeldhcp::Client::new(transaction());
    let first_step = client.begin();
    let first = run(&mut client, first_step, STEP_TIMEOUT_MS);
    let result = match first {
        Ok(lease) => Ok(lease),
        Err(_) => {
            // One retry, same transaction id, longer wait per step.
            let retry_step = client.retry();
            run(&mut client, retry_step, RETRY_STEP_TIMEOUT_MS)
        }
    };
    let mut report = Report {
        lease: None,
        attempts: if client.has_retried() { 2 } else { 1 },
        sent: SENT.load(Ordering::Relaxed),
        received: RECEIVED.load(Ordering::Relaxed),
        ignored: IGNORED.load(Ordering::Relaxed) + INVALID_CHECKSUM.load(Ordering::Relaxed),
        waited_ms: now_ms().saturating_sub(started),
        error: "",
    };
    match result {
        Ok(lease) => {
            let config = adopt(lease);
            report.lease = Some(lease);
            crate::kprintln!(
                "[dhcp] lease      {}/{} gw {} dns {} | server {} | lease {} s | mask {} | {} ms",
                super::ip_text(config.address),
                config.prefix,
                super::ip_text(config.gateway),
                dns_text(config.dns),
                super::ip_text(lease.server),
                lease.lease_seconds,
                match lease.mask_source {
                    MaskSource::Option => "option 1",
                    MaskSource::ClassDefault => "class default",
                },
                report.waited_ms
            );
        }
        Err(error) => {
            report.error = error.as_str();
            crate::kprintln!(
                "[dhcp] address    none | {} | {} attempt(s) | {} sent, {} received | {} ms | boot continues",
                error.as_str(),
                report.attempts,
                report.sent,
                report.received,
                report.waited_ms
            );
        }
    }
    report
}
