//! ANGEL DHCP — the boot-time address request on top of the net stack.
//!
//! The exchange itself lives in `libs/angeldhcp`: the codec and the state
//! machine are driven by host tests there. This module owns what the library
//! must not: a DHCP message becomes a UDP datagram inside an IPv4 packet inside
//! an Ethernet frame, the frames go out through the e1000 driver, replies arrive
//! through the polled receive path, and every wait has a deadline.
//!
//! The client is non-blocking. [`start`] sends the first DISCOVER during boot
//! and returns at once, so the login prompt and the desktop never wait for the
//! network. [`tick`], called from [`super::poll`], sends the unicast renewal
//! REQUEST when half the lease time has passed and applies the new ACK.
//! Waiting for a reply is bounded by the 1 s / 2 s / 4 s retry schedule in the
//! library (7 s in total). When no server answers and the interface has no
//! static configuration, the stack adopts a 169.254/16 link-local address and
//! logs one line, so boot never hangs. [`request_now`] runs the same exchange
//! synchronously for `ip renew` and the settings window.
//!
//! Broadcast DISCOVER and REQUEST use source 0.0.0.0, destination
//! 255.255.255.255 and the broadcast flag. Renewal sends a unicast REQUEST
//! with `ciaddr` set and no option 50 or 54. The UDP checksum is verified when
//! the server sets one; a zero checksum is accepted, as IPv4 permits.
//!
//! There is no release or decline. An exchange that ends without a lease keeps
//! an already bound lease and retries later instead of dropping the interface.

use alloc::string::String;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use angeldhcp::{self, Lease, MaskSource, Step};

use super::config::{Config, MAX_DNS};
use super::ipv4::{self, Ipv4};
use super::packet::Packet;
use super::{ethernet, now_ms, udp, UdpSend};
use crate::sync::SpinLock;

/// Longest DHCP message this slice accepts. A reply with the options the client
/// asks for is far shorter; the slot is fixed so no allocator runs here.
const MESSAGE_MAX: usize = 576;
const UDP_HEADER_LEN: usize = udp::HEADER_LEN;
const UDP_TTL: u8 = 64;
/// Client port the reply must be addressed to.
const CLIENT_PORT: u16 = angeldhcp::CLIENT_PORT;
const SERVER_PORT: u16 = angeldhcp::SERVER_PORT;
/// Name the client asks the server to record. The kernel has no host name
/// setting of its own, so this is the name on the boot banner.
const HOST_NAME: &str = "angelos";
/// First-attempt wait per step, kept for callers that print the schedule.
pub const STEP_TIMEOUT_MS: u64 = angeldhcp::RETRY_TIMEOUTS_MS[0];
/// Whole exchange budget from the library retry schedule.
pub const TOTAL_TIMEOUT_MS: u64 = angeldhcp::TOTAL_TIMEOUT_MS;
/// If a renewal cannot be completed and an old lease is still held, try again
/// after this long instead of blocking or dropping the address.
const RENEW_RETRY_MS: u64 = 5_000;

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
static TRANSACTIONS: AtomicU32 = AtomicU32::new(1);

/// When the last lease was adopted, in the same milliseconds-from-boot unit as
/// [`super::now_ms`]. A zero age with `ADOPTED` false means no lease this boot.
static ADOPTED_MS: AtomicU64 = AtomicU64::new(0);
static ADOPTED: AtomicBool = AtomicBool::new(false);

/// One transaction id per exchange, mixed from the TSC and a counter so two
/// runs on the same machine do not look like the same exchange.
fn transaction() -> u32 {
    let counter = TRANSACTIONS.fetch_add(1, Ordering::Relaxed);
    let mixed = (super::now_us() as u32) ^ counter.wrapping_mul(0x9E37_79B9) ^ 0x414E_0000;
    if mixed == 0 {
        0xA11E_0001
    } else {
        mixed
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Idle,
    Discovering,
    Renewing,
}

struct Engine {
    mode: Mode,
    client: Option<angeldhcp::Client>,
    deadline_ms: u64,
    pending: Option<Step>,
    exchange_started_ms: u64,
    renewal_due_ms: u64,
    lease: Option<Lease>,
    acquired_ms: u64,
    sent: u64,
    received: u64,
    ignored: u64,
    attempts: u8,
    done: bool,
    report_lease: Option<Lease>,
    last_error: &'static str,
}

impl Engine {
    const fn new() -> Self {
        Engine {
            mode: Mode::Idle,
            client: None,
            deadline_ms: 0,
            pending: None,
            exchange_started_ms: 0,
            renewal_due_ms: 0,
            lease: None,
            acquired_ms: 0,
            sent: 0,
            received: 0,
            ignored: 0,
            attempts: 0,
            done: false,
            report_lease: None,
            last_error: "",
        }
    }
}

static ENGINE: SpinLock<Engine> = SpinLock::new(Engine::new());

/// What a synchronous exchange reports to the shell or settings window.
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

/// Live lease details for `ip`, computed from the stored lease and clock.
#[derive(Clone, Copy)]
pub struct LeaseInfo {
    pub address: Ipv4,
    pub mask: Ipv4,
    pub prefix: u8,
    pub gateway: Ipv4,
    pub lease_seconds: u32,
    pub age_ms: u64,
    pub remaining_ms: u64,
    pub renewal_in_ms: u64,
    pub server: Ipv4,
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

/// Build and send a broadcast DISCOVER or REQUEST: broadcast MAC, broadcast
/// destination address, source address 0.0.0.0: the machine has no address yet.
fn transmit_broadcast(step: &Step) -> bool {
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
    ) && udp::write(
        &mut frame,
        [0, 0, 0, 0],
        [255, 255, 255, 255],
        CLIENT_PORT,
        SERVER_PORT,
        &message[..length],
    ) && frame.pad_to_min();
    if !built {
        return false;
    }
    SENT.fetch_add(1, Ordering::Relaxed);
    super::send(frame.as_slice())
}

/// Build and send the unicast renewal REQUEST. The source address is the bound
/// lease address; ARP for the server or gateway may take one tick, so the
/// caller retries while the transmit reports `Pending`.
fn transmit_renew(step: &Step) -> UdpSend {
    let mut message = [0u8; 320];
    let length = match *step {
        Step::SendRenew {
            transaction,
            address,
            ..
        } => angeldhcp::write_renew(
            &mut message,
            super::our_mac(),
            transaction,
            address,
            Some(HOST_NAME),
        ),
        _ => return UdpSend::Failed,
    };
    let length = match length {
        Ok(length) => length,
        Err(_) => return UdpSend::Failed,
    };
    let server = match *step {
        Step::SendRenew { server, .. } => server,
        _ => return UdpSend::Failed,
    };
    let outcome = super::udp_try_send(server, SERVER_PORT, CLIENT_PORT, &message[..length]);
    if outcome == UdpSend::Sent {
        SENT.fetch_add(1, Ordering::Relaxed);
    }
    outcome
}

fn dns_list_text(servers: &[Ipv4; MAX_DNS], count: u8) -> String {
    if count == 0 {
        return String::from("-");
    }
    let mut text = String::new();
    for slot in 0..count.min(MAX_DNS as u8) as usize {
        if slot > 0 {
            text.push(',');
        }
        let _ = write!(text, "{}", super::ip_text(servers[slot]));
    }
    text
}

/// Hand a lease to the one configuration store. A lease without a router keeps
/// the gateway that was configured before; a lease without option 6 keeps the
/// previous resolver list.
fn adopt_lease(lease: Lease) -> Config {
    let current = super::configuration();
    let (dns, dns_servers, dns_count, dns_manual) = if lease.dns_count > 0 {
        (
            lease.dns_servers[0],
            lease.dns_servers,
            lease.dns_count,
            false,
        )
    } else {
        (
            current.dns,
            current.dns_servers,
            current.dns_count,
            current.dns_manual,
        )
    };
    let config = Config {
        address: lease.address,
        prefix: lease.prefix,
        gateway: lease.gateway.unwrap_or(current.gateway),
        dns,
        dns_servers,
        dns_count,
        dns_manual,
        ipv6: current.ipv6,
        ipv6_prefix: current.ipv6_prefix,
        ipv6_gateway: current.ipv6_gateway,
        source: "dhcp",
    };
    // Record when the lease was taken before the flag turns it visible, so a
    // reader never sees an age counted from an older lease.
    ADOPTED_MS.store(super::now_ms(), Ordering::Relaxed);
    ADOPTED.store(true, Ordering::Relaxed);
    super::adopt(config)
}

/// 169.254/16 address derived from the last two MAC octets. Used when no DHCP
/// server answers, so the interface still has a valid local address.
pub fn link_local_address(mac: [u8; 6]) -> Ipv4 {
    let mut address = [169, 254, mac[4], mac[5]];
    if address[2] == 0 && address[3] == 0 {
        address[2] = 1;
        address[3] = 1;
    }
    if address[3] == 0 {
        address[3] = 1;
    }
    if address[3] == 255 {
        address[3] = 254;
    }
    address
}

fn adopt_link_local(error: angeldhcp::Error, now: u64, started: u64) {
    let address = link_local_address(super::our_mac());
    let current = super::configuration();
    let config = Config {
        address,
        prefix: 16,
        gateway: [0, 0, 0, 0],
        dns: [0, 0, 0, 0],
        dns_servers: [[0, 0, 0, 0]; MAX_DNS],
        dns_count: 0,
        dns_manual: false,
        ipv6: current.ipv6,
        ipv6_prefix: current.ipv6_prefix,
        ipv6_gateway: current.ipv6_gateway,
        source: "link-local",
    };
    ADOPTED.store(false, Ordering::Relaxed);
    ADOPTED_MS.store(0, Ordering::Relaxed);
    super::adopt(config);
    crate::kprintln!(
        "[dhcp] fallback   {}/16 | {} | link-local address adopted | {} ms",
        super::ip_text(address),
        error.as_str(),
        now.saturating_sub(started)
    );
}

fn admit_failure(error: angeldhcp::Error, now: u64, started: u64) {
    let current = super::configuration();
    if current.source == "default" || current.source == "link-local" {
        adopt_link_local(error, now, started);
    } else {
        crate::kprintln!(
            "[dhcp] address    none | {} | keeping {} configuration",
            error.as_str(),
            current.source
        );
    }
}

fn complete_lease(engine: &mut Engine, lease: Lease, now: u64) {
    let waited = now.saturating_sub(engine.exchange_started_ms);
    let renewed = engine.mode == Mode::Renewing;
    let config = adopt_lease(lease);
    engine.lease = Some(lease);
    engine.acquired_ms = now;
    engine.renewal_due_ms = match lease.renew_after_ms() {
        Some(delay) => now.saturating_add(delay),
        None => u64::MAX,
    };
    engine.mode = Mode::Idle;
    engine.client = None;
    engine.pending = None;
    engine.deadline_ms = 0;
    engine.done = true;
    engine.report_lease = Some(lease);
    engine.last_error = "";
    if renewed {
        crate::kprintln!(
            "[dhcp] renew      {}/{} gw {} dns {} | server {} | lease {} s | T1 {} s | {} ms",
            super::ip_text(config.address),
            config.prefix,
            super::ip_text(config.gateway),
            dns_list_text(&lease.dns_servers, lease.dns_count),
            super::ip_text(lease.server),
            lease.lease_seconds,
            lease.lease_seconds / 2,
            waited
        );
    } else {
        crate::kprintln!(
            "[dhcp] lease      {}/{} gw {} dns {} | server {} | lease {} s | mask {} | {} ms",
            super::ip_text(config.address),
            config.prefix,
            super::ip_text(config.gateway),
            dns_list_text(&lease.dns_servers, lease.dns_count),
            super::ip_text(lease.server),
            lease.lease_seconds,
            match lease.mask_source {
                MaskSource::Option => "option 1",
                MaskSource::ClassDefault => "class default",
            },
            waited
        );
    }
}

fn begin_discovery(engine: &mut Engine, now: u64) -> Step {
    let mut client = angeldhcp::Client::new(transaction());
    let step = client.begin();
    engine.client = Some(client);
    engine.mode = Mode::Discovering;
    engine.exchange_started_ms = now;
    engine.deadline_ms = 0;
    engine.pending = None;
    engine.sent = 0;
    engine.received = 0;
    engine.ignored = 0;
    engine.attempts = 1;
    engine.done = false;
    engine.report_lease = None;
    engine.last_error = "";
    step
}

fn start_renewal(engine: &mut Engine, lease: Lease, now: u64) -> Step {
    let mut client = angeldhcp::Client::new(transaction());
    let step = client.begin_renew(lease);
    engine.client = Some(client);
    engine.mode = Mode::Renewing;
    engine.exchange_started_ms = now;
    engine.deadline_ms = 0;
    engine.pending = None;
    engine.sent = 0;
    engine.received = 0;
    engine.ignored = 0;
    engine.attempts = 1;
    engine.done = false;
    engine.report_lease = None;
    engine.last_error = "";
    step
}

fn finish_exchange(engine: &mut Engine, error: angeldhcp::Error, now: u64) {
    let started = engine.exchange_started_ms;
    engine.mode = Mode::Idle;
    engine.client = None;
    engine.pending = None;
    engine.deadline_ms = 0;
    engine.done = true;
    engine.report_lease = None;
    engine.last_error = error.as_str();
    if engine.lease.is_some() {
        engine.renewal_due_ms = now.saturating_add(RENEW_RETRY_MS);
        crate::kprintln!(
            "[dhcp] renew      failed: {} | keeping lease | retry in {} ms | {} ms",
            error.as_str(),
            RENEW_RETRY_MS,
            now.saturating_sub(started)
        );
    } else {
        admit_failure(error, now, started);
    }
}

fn send_step(engine: &mut Engine, step: Step, now: u64) {
    let attempt = engine
        .client
        .as_ref()
        .map(|client| client.attempt())
        .unwrap_or(0);
    let timeout = angeldhcp::attempt_timeout_ms(attempt);
    let budget = engine
        .exchange_started_ms
        .saturating_add(angeldhcp::TOTAL_TIMEOUT_MS);
    let deadline = now.saturating_add(timeout);
    // A reply that was polled late still advances the exchange: give the
    // next step its own timeout instead of a deadline already in the past.
    engine.deadline_ms = if now < budget {
        deadline.min(budget)
    } else {
        deadline
    };
    match step {
        Step::SendRenew { .. } => match transmit_renew(&step) {
            UdpSend::Sent => {
                engine.sent += 1;
                engine.pending = None;
            }
            UdpSend::Pending => {
                engine.pending = Some(step);
            }
            UdpSend::Failed => {
                engine.pending = None;
                fail_exchange(engine, angeldhcp::Error::Transmit, now);
            }
        },
        Step::SendDiscover { .. } | Step::SendRequest { .. } => {
            engine.pending = None;
            if transmit_broadcast(&step) {
                engine.sent += 1;
            } else {
                fail_exchange(engine, angeldhcp::Error::Transmit, now);
            }
        }
        _ => {}
    }
}

fn handle_step(engine: &mut Engine, step: Step, now: u64) {
    match step {
        Step::Complete(lease) => complete_lease(engine, lease, now),
        Step::Failed(error) => fail_exchange(engine, error, now),
        Step::SendDiscover { .. } | Step::SendRequest { .. } | Step::SendRenew { .. } => {
            engine.pending = None;
            send_step(engine, step, now);
        }
        Step::Ignore => {}
    }
}

fn fail_exchange(engine: &mut Engine, error: angeldhcp::Error, now: u64) {
    engine.pending = None;
    if engine.mode == Mode::Renewing && error == angeldhcp::Error::Nak {
        crate::kprintln!("[dhcp] renew      NAK from server | restarting DISCOVER");
        let step = begin_discovery(engine, now);
        send_step(engine, step, now);
        return;
    }
    let next = match engine.client.as_mut() {
        Some(client) => client.retry(),
        None => Step::Failed(error),
    };
    match next {
        Step::SendDiscover { .. } | Step::SendRequest { .. } | Step::SendRenew { .. } => {
            engine.attempts = engine.attempts.saturating_add(1);
            send_step(engine, next, now);
        }
        _ => finish_exchange(engine, error, now),
    }
}

/// One network tick: take a reply from the mailbox, answer a deadline with the
/// next backoff retry, and start the renewal when T1 has passed. Called from
/// [`super::poll`], so every network wait and every login/shell input wait
/// advances the client.
pub fn tick(now: u64) {
    let mut message = [0u8; MESSAGE_MAX];
    let maybe_len = take_message(&mut message);
    let mut engine = ENGINE.lock();
    let mut advanced = false;
    if let Some(len) = maybe_len {
        if engine.mode != Mode::Idle {
            let step = match engine.client.as_mut() {
                Some(client) => client.on_packet(&message[..len]),
                None => Step::Ignore,
            };
            if step == Step::Ignore {
                engine.ignored += 1;
            } else {
                engine.received += 1;
                handle_step(&mut engine, step, now);
                advanced = true;
            }
        } else {
            engine.ignored += 1;
        }
    }
    if engine.mode != Mode::Idle {
        if let Some(step) = engine.pending {
            match transmit_renew(&step) {
                UdpSend::Sent => {
                    engine.sent += 1;
                    engine.pending = None;
                }
                UdpSend::Pending => {}
                UdpSend::Failed => {
                    engine.pending = None;
                    fail_exchange(&mut engine, angeldhcp::Error::Transmit, now);
                }
            }
        }
    }
    if engine.mode != Mode::Idle && !advanced && now >= engine.deadline_ms {
        engine.pending = None;
        let budget = engine
            .exchange_started_ms
            .saturating_add(angeldhcp::TOTAL_TIMEOUT_MS);
        if now >= budget {
            finish_exchange(&mut engine, angeldhcp::Error::Timeout, now);
        } else {
            let step = match engine.client.as_mut() {
                Some(client) => client.on_deadline(),
                None => Step::Failed(angeldhcp::Error::Timeout),
            };
            handle_step(&mut engine, step, now);
        }
    }
    if engine.mode == Mode::Idle && engine.lease.is_some() && now >= engine.renewal_due_ms {
        if let Some(lease) = engine.lease {
            let step = start_renewal(&mut engine, lease, now);
            crate::kprintln!(
                "[dhcp] renew      T1 reached | unicast REQUEST to {} | {} s lease",
                super::ip_text(lease.server),
                lease.lease_seconds
            );
            send_step(&mut engine, step, now);
        }
    }
}

/// Start the DHCP client in the background. Called during boot after the NIC
/// is up; sends the first DISCOVER and returns without waiting. With a static
/// `/etc/network.conf` or no adapter it does nothing.
pub fn start() -> bool {
    if !super::ready() {
        return false;
    }
    let config = super::configuration();
    if config.source != "default" {
        return false;
    }
    discard_message();
    let now = now_ms();
    let mut engine = ENGINE.lock();
    if engine.mode != Mode::Idle || engine.lease.is_some() {
        return false;
    }
    let step = begin_discovery(&mut engine, now);
    let xid = engine
        .client
        .as_ref()
        .map(|client| client.transaction())
        .unwrap_or(0);
    crate::kprintln!(
        "[dhcp] start      DISCOVER xid 0x{:08x} | retry 1/2/4 s | timeout {} ms | background",
        xid,
        angeldhcp::TOTAL_TIMEOUT_MS
    );
    send_step(&mut engine, step, now);
    true
}

fn report_of(engine: &Engine, started: u64) -> Report {
    Report {
        lease: engine.report_lease,
        attempts: engine.attempts,
        sent: engine.sent,
        received: engine.received,
        ignored: engine.ignored,
        waited_ms: now_ms().saturating_sub(started),
        error: engine.last_error,
    }
}

/// Run one full DISCOVER/OFFER/REQUEST/ACK exchange synchronously and wait for
/// the outcome. Used by `ip renew` and the settings window; boot uses
/// [`start`] instead so nothing waits for the network.
pub fn request_now() -> Report {
    if !super::ready() {
        return Report::skipped("no adapter");
    }
    discard_message();
    let started = now_ms();
    let mut engine = ENGINE.lock();
    let step = begin_discovery(&mut engine, started);
    let xid = engine
        .client
        .as_ref()
        .map(|client| client.transaction())
        .unwrap_or(0);
    crate::kprintln!(
        "[dhcp] request    DISCOVER xid 0x{:08x} | wait up to {} ms",
        xid,
        angeldhcp::TOTAL_TIMEOUT_MS
    );
    send_step(&mut engine, step, started);
    drop(engine);
    let hard_deadline = started.saturating_add(angeldhcp::TOTAL_TIMEOUT_MS.saturating_add(500));
    loop {
        let _ = super::poll();
        let mut engine = ENGINE.lock();
        if engine.done {
            return report_of(&engine, started);
        }
        let now = now_ms();
        if now >= hard_deadline {
            if engine.mode != Mode::Idle {
                finish_exchange(&mut engine, angeldhcp::Error::Timeout, now);
            }
            return report_of(&engine, started);
        }
        drop(engine);
        core::hint::spin_loop();
    }
}

/// Synchronous request used by the settings Network page. Same exchange as
/// [`request_now`]; kept under the old name so the settings call site is unchanged.
pub fn boot() -> Report {
    request_now()
}

/// Age of the lease this boot adopted, in milliseconds, or `None` when no lease
/// was taken since the last boot.
pub fn lease_age_ms() -> Option<u64> {
    if !ADOPTED.load(Ordering::Relaxed) {
        return None;
    }
    Some(super::now_ms().saturating_sub(ADOPTED_MS.load(Ordering::Relaxed)))
}

/// Live lease details for `ip`, or `None` when the address came from a static
/// file or the link-local fallback.
pub fn lease_info() -> Option<LeaseInfo> {
    let now = now_ms();
    let engine = ENGINE.lock();
    let lease = engine.lease?;
    let age_ms = now.saturating_sub(engine.acquired_ms);
    let total_ms = (lease.lease_seconds as u64).saturating_mul(1_000);
    let remaining_ms = if lease.lease_seconds == u32::MAX {
        u64::MAX
    } else {
        total_ms.saturating_sub(age_ms)
    };
    let renewal_in_ms = if engine.renewal_due_ms == u64::MAX {
        u64::MAX
    } else {
        engine.renewal_due_ms.saturating_sub(now)
    };
    Some(LeaseInfo {
        address: lease.address,
        mask: lease.mask,
        prefix: lease.prefix,
        gateway: lease.gateway.unwrap_or([0, 0, 0, 0]),
        lease_seconds: lease.lease_seconds,
        age_ms,
        remaining_ms,
        renewal_in_ms,
        server: lease.server,
    })
}
