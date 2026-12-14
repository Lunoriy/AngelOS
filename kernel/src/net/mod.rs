//! ANGEL NET — Ethernet, ARP, IPv4, ICMP, UDP and TCP over one Intel e1000.
//!
//! Scope of this slice: find a NIC during PCI enumeration, bring it up, speak
//! Ethernet/ARP/IPv4/ICMP, carry UDP datagrams and run real TCP connections,
//! and expose both transports through the socket table in [`socket`]. The
//! descriptor binding of that table is the job of the descriptor slice; this
//! module keeps the meeting point in [`sockfd`].
//!
//! There is no DHCP, IPv6, routing, forwarding, DNS, ICMP error generation or
//! firewall yet.
//!
//! Receive is polled. Interrupts stay masked in the controller (`IMS = 0`) and
//! [`poll`] drains the ring on demand: the boot path is single-threaded, there is
//! no receive consumer thread yet, and an interrupt handler sharing the
//! descriptor ring needs a synchronisation layer that this slice does not have.
//! The cost is that an unsolicited frame waits until the next [`poll`] call; the
//! boot probe polls while it waits, so echo replies and ARP answers are handled
//! promptly.

pub mod arp;
pub mod checksum;
pub mod config;
pub mod e1000;
pub mod ethernet;
pub mod icmp;
pub mod ipv4;
pub mod packet;
pub mod sockfd;
pub mod socket;
pub mod tcp;
pub mod udp;
mod tests;

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::sync::SpinLock;

pub use config::Config;
pub use ethernet::Mac;
pub use ipv4::Ipv4;
pub use packet::Packet;

/// Identifier used for our own echo requests, "AN".
pub const PING_IDENTIFIER: u16 = 0x414E;
const PING_PAYLOAD: &[u8] = b"ANGEL";
const IP_TTL: u8 = 64;
const POLL_BATCH: usize = 64;
/// Resend an unresolved request this often until the caller's deadline.
const ARP_RETRY_MS: u64 = 250;

static CONFIG: SpinLock<Config> = SpinLock::new(config::DEFAULT);
static CACHE: SpinLock<arp::Cache> = SpinLock::new(arp::Cache::new());

static RX_FRAMES: AtomicU64 = AtomicU64::new(0);
static RX_DROPPED: AtomicU64 = AtomicU64::new(0);
static RX_FILTERED: AtomicU64 = AtomicU64::new(0);
static RX_UNSUPPORTED: AtomicU64 = AtomicU64::new(0);
static ARP_REQUESTS: AtomicU64 = AtomicU64::new(0);
static ARP_SENT: AtomicU64 = AtomicU64::new(0);
static ARP_REPLIES: AtomicU64 = AtomicU64::new(0);
static ARP_LEARNED: AtomicU64 = AtomicU64::new(0);
static ARP_INVALID: AtomicU64 = AtomicU64::new(0);
static ARP_IGNORED: AtomicU64 = AtomicU64::new(0);
static IPV4_FRAMES: AtomicU64 = AtomicU64::new(0);
static IPV4_INVALID: AtomicU64 = AtomicU64::new(0);
static IPV4_NOT_OURS: AtomicU64 = AtomicU64::new(0);
static IPV4_UNSUPPORTED: AtomicU64 = AtomicU64::new(0);
static ICMP_REQUESTS: AtomicU64 = AtomicU64::new(0);
static ICMP_SENT: AtomicU64 = AtomicU64::new(0);
static ICMP_REPLIES: AtomicU64 = AtomicU64::new(0);
static ICMP_INVALID: AtomicU64 = AtomicU64::new(0);
static ICMP_INVALID_REPLIES: AtomicU64 = AtomicU64::new(0);
static ICMP_UNREACHABLE: AtomicU64 = AtomicU64::new(0);
static UDP_INVALID: AtomicU64 = AtomicU64::new(0);
static UDP_UNMATCHED: AtomicU64 = AtomicU64::new(0);
static TCP_INVALID: AtomicU64 = AtomicU64::new(0);
static TX_FAILED: AtomicU64 = AtomicU64::new(0);
static IDENTIFICATION: AtomicU32 = AtomicU32::new(1);

static PING_SEQUENCE: AtomicU32 = AtomicU32::new(0);
static PING_SEEN: AtomicU64 = AtomicU64::new(0);

fn ticks() -> u64 {
    // SAFETY: RDTSC is architectural on x86-64, needs no memory and is already
    // calibrated by the benchmark path; an unprivileged read cannot fault.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Milliseconds from the TSC. Bounded arithmetic; never zero-divides because the
/// frequency is clamped to at least 1 Hz.
pub fn now_ms() -> u64 {
    let hz = crate::cpu::info().tsc_hz.max(1);
    ((ticks() as u128 * 1000) / hz as u128) as u64
}

/// Microseconds from the same counter, used for round-trip times that are
/// shorter than one millisecond in an emulator.
pub fn now_us() -> u64 {
    let hz = crate::cpu::info().tsc_hz.max(1);
    ((ticks() as u128 * 1_000_000) / hz as u128) as u64
}

fn next_identification() -> u16 {
    IDENTIFICATION.fetch_add(1, Ordering::Relaxed) as u16
}

#[derive(Clone, Copy)]
pub struct Report {
    pub found: bool,
    pub ready: bool,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub device_id: u16,
    pub bar: u64,
    pub mac: Mac,
    pub link: bool,
    pub config: Config,
    pub error: &'static str,
}

#[derive(Clone, Copy)]
pub struct Counters {
    pub rx_frames: u64,
    pub rx_dropped: u64,
    pub rx_filtered: u64,
    pub rx_unsupported: u64,
    pub arp_requests: u64,
    pub arp_sent: u64,
    pub arp_replies: u64,
    pub arp_learned: u64,
    pub arp_invalid: u64,
    pub arp_ignored: u64,
    pub ipv4_frames: u64,
    pub ipv4_invalid: u64,
    pub ipv4_not_ours: u64,
    pub ipv4_unsupported: u64,
    pub icmp_requests: u64,
    pub icmp_sent: u64,
    pub icmp_replies: u64,
    pub icmp_invalid: u64,
    pub icmp_invalid_replies: u64,
    pub icmp_unreachable: u64,
    pub udp_invalid: u64,
    pub udp_unmatched: u64,
    pub tcp_invalid: u64,
    pub tx_failed: u64,
}

pub fn counters() -> Counters {
    Counters {
        rx_frames: RX_FRAMES.load(Ordering::Relaxed),
        rx_dropped: RX_DROPPED.load(Ordering::Relaxed),
        rx_filtered: RX_FILTERED.load(Ordering::Relaxed),
        rx_unsupported: RX_UNSUPPORTED.load(Ordering::Relaxed),
        arp_requests: ARP_REQUESTS.load(Ordering::Relaxed),
        arp_sent: ARP_SENT.load(Ordering::Relaxed),
        arp_replies: ARP_REPLIES.load(Ordering::Relaxed),
        arp_learned: ARP_LEARNED.load(Ordering::Relaxed),
        arp_invalid: ARP_INVALID.load(Ordering::Relaxed),
        arp_ignored: ARP_IGNORED.load(Ordering::Relaxed),
        ipv4_frames: IPV4_FRAMES.load(Ordering::Relaxed),
        ipv4_invalid: IPV4_INVALID.load(Ordering::Relaxed),
        ipv4_not_ours: IPV4_NOT_OURS.load(Ordering::Relaxed),
        ipv4_unsupported: IPV4_UNSUPPORTED.load(Ordering::Relaxed),
        icmp_requests: ICMP_REQUESTS.load(Ordering::Relaxed),
        icmp_sent: ICMP_SENT.load(Ordering::Relaxed),
        icmp_replies: ICMP_REPLIES.load(Ordering::Relaxed),
        icmp_invalid: ICMP_INVALID.load(Ordering::Relaxed),
        icmp_invalid_replies: ICMP_INVALID_REPLIES.load(Ordering::Relaxed),
        icmp_unreachable: ICMP_UNREACHABLE.load(Ordering::Relaxed),
        udp_invalid: UDP_INVALID.load(Ordering::Relaxed),
        udp_unmatched: UDP_UNMATCHED.load(Ordering::Relaxed),
        tcp_invalid: TCP_INVALID.load(Ordering::Relaxed),
        tx_failed: TX_FAILED.load(Ordering::Relaxed),
    }
}

/// Find and start a supported controller, then load the address. This runs once
/// after the store and VFS are up, so `/etc/network.conf` can be read.
pub fn init() -> Report {
    let config = config::load();
    *CONFIG.lock() = config;
    sockfd::init();
    let mut report = Report {
        found: false,
        ready: false,
        bus: 0,
        device: 0,
        function: 0,
        device_id: 0,
        bar: 0,
        mac: [0; 6],
        link: false,
        config,
        error: "",
    };
    let Some(device) = e1000::find() else {
        report.error = "no supported NIC (Intel e1000) in the PCI table";
        return report;
    };
    report.found = true;
    report.bus = device.bus;
    report.device = device.device;
    report.function = device.function;
    report.device_id = device.device_id;
    report.bar = device.bars[0];
    let nic = e1000::init(&device);
    report.ready = nic.ready;
    report.mac = nic.mac;
    report.link = nic.link;
    report.error = nic.error;
    report
}

/// Re-read `/etc/network.conf` and adopt it without touching the descriptor
/// rings. Returns the active configuration.
pub fn reload() -> Config {
    let config = config::load();
    *CONFIG.lock() = config;
    CACHE.lock().clear();
    sockfd::init();
    config
}

pub fn configuration() -> Config {
    *CONFIG.lock()
}

pub fn ready() -> bool {
    e1000::is_ready()
}

fn our_mac() -> Mac {
    e1000::mac()
}

#[derive(Clone, Copy)]
pub struct ArpRow {
    pub address: Ipv4,
    pub mac: Mac,
    pub expires_in_ms: u64,
}

pub fn arp_table() -> [Option<ArpRow>; arp::MAX_ENTRIES] {
    let now = now_ms();
    let cache = CACHE.lock();
    let mut rows = [None; arp::MAX_ENTRIES];
    for (index, row) in rows.iter_mut().enumerate() {
        if let Some((address, mac, expires_in_ms)) = cache.at(index, now) {
            *row = Some(ArpRow {
                address,
                mac,
                expires_in_ms,
            });
        }
    }
    rows
}

/// Drain up to [`POLL_BATCH`] received frames. Returns how many were handled.
pub fn poll() -> usize {
    let mut packet = Packet::new();
    let mut handled = 0usize;
    while handled < POLL_BATCH {
        match e1000::receive(&mut packet) {
            None => break,
            Some(0) => {
                RX_DROPPED.fetch_add(1, Ordering::Relaxed);
            }
            Some(_) => {
                RX_FRAMES.fetch_add(1, Ordering::Relaxed);
                handle_frame(packet.as_slice());
                handled += 1;
            }
        }
    }
    handled
}

fn handle_frame(frame: &[u8]) {
    let header = match ethernet::parse(frame) {
        Ok(header) => header,
        Err(_) => {
            RX_DROPPED.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    let unicast_for_us = ethernet::is_unicast_for(&header.destination, &our_mac());
    if !unicast_for_us && !ethernet::is_broadcast(&header.destination) {
        RX_FILTERED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let payload = &frame[ethernet::HEADER_LEN..];
    match header.ethertype {
        ethernet::ETHERTYPE_ARP => handle_arp(header.source, payload),
        ethernet::ETHERTYPE_IPV4 => handle_ipv4(header.source, payload),
        _ => {
            RX_UNSUPPORTED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn handle_arp(source_mac: Mac, payload: &[u8]) {
    let message = match arp::parse(payload) {
        Ok(message) => message,
        Err(_) => {
            ARP_INVALID.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    // Learning from both requests and replies keeps the first reply usable even
    // when the peer answers from a different socket than we expected.
    CACHE.lock().insert(message.sender_ip, message.sender_mac, now_ms());
    ARP_LEARNED.fetch_add(1, Ordering::Relaxed);
    if message.operation == arp::OP_REPLY {
        ARP_REPLIES.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let config = *CONFIG.lock();
    if message.target_ip != config.address {
        ARP_IGNORED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let _ = source_mac;
    ARP_REQUESTS.fetch_add(1, Ordering::Relaxed);
    let mut reply = Packet::new();
    if arp::write_reply(&mut reply, our_mac(), config.address, &message) {
        send(reply.as_slice());
    }
}

fn handle_ipv4(source_mac: Mac, payload: &[u8]) {
    let (header, body) = match ipv4::parse(payload) {
        Ok(parsed) => parsed,
        Err(_) => {
            IPV4_INVALID.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    IPV4_FRAMES.fetch_add(1, Ordering::Relaxed);
    let config = *CONFIG.lock();
    if header.destination != config.address {
        IPV4_NOT_OURS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    match header.protocol {
        ipv4::PROTOC_ICMP => handle_icmp(header.source, source_mac, config.address, body),
        udp::PROTOC_UDP => handle_udp(header.source, body),
        tcp::PROTOC_TCP => handle_tcp(header.source, source_mac, config.address, body),
        _ => {
            IPV4_UNSUPPORTED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn handle_icmp(source: Ipv4, source_mac: Mac, our_ip: Ipv4, body: &[u8]) {
    let echo = match icmp::parse(body) {
        Ok(echo) => echo,
        Err(_) => {
            // Not an echo. A destination-unreachable is a documented error, not
            // corruption, and it is the only error this slice acts on.
            handle_icmp_error(body);
            return;
        }
    };
    CACHE.lock().insert(source, source_mac, now_ms());
    if echo.kind == icmp::ECHO_REQUEST {
        ICMP_REQUESTS.fetch_add(1, Ordering::Relaxed);
        let mut reply = Packet::new();
        let body_len = icmp::HEADER_LEN + echo.payload_len;
        let built = ethernet::write(&mut reply, source_mac, our_mac(), ethernet::ETHERTYPE_IPV4)
            && ipv4::write(
                &mut reply,
                our_ip,
                source,
                ipv4::PROTOC_ICMP,
                IP_TTL,
                next_identification(),
                body_len,
            )
            && icmp::write_reply(&mut reply, body)
            && reply.pad_to_min();
        if built {
            send(reply.as_slice());
        }
        return;
    }
    ICMP_REPLIES.fetch_add(1, Ordering::Relaxed);
    if echo.identifier != PING_IDENTIFIER {
        ICMP_INVALID_REPLIES.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if PING_SEQUENCE.load(Ordering::SeqCst) == echo.sequence as u32 {
        PING_SEEN.fetch_add(1, Ordering::SeqCst);
    }
}

/// An ICMP error message. Only destination-unreachable is recognised, and only
/// to end the socket attempt it quotes. Every field is bounds-checked by the
/// parser, so a malformed or hostile message is counted and dropped, never
/// allowed to trap the stack.
fn handle_icmp_error(body: &[u8]) {
    match icmp::parse_unreachable(body) {
        Ok(unreachable) => {
            ICMP_UNREACHABLE.fetch_add(1, Ordering::Relaxed);
            if unreachable.code == icmp::CODE_PORT_UNREACHABLE {
                sockfd::on_unreachable(unreachable.source, unreachable.destination_port);
            }
        }
        Err(_) => {
            ICMP_INVALID.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn handle_udp(source: Ipv4, body: &[u8]) {
    let config = *CONFIG.lock();
    let datagram = match udp::parse(source, config.address, body) {
        Ok(datagram) => datagram,
        Err(_) => {
            UDP_INVALID.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    let start = udp::HEADER_LEN;
    let end = start + datagram.payload_len;
    let delivered =
        sockfd::on_udp(source, datagram.source_port, datagram.destination_port, &body[start..end]);
    if !delivered {
        // No socket waits on that port. This slice emits no ICMP errors, so the
        // datagram is counted and dropped; the sender sees its own timeout.
        UDP_UNMATCHED.fetch_add(1, Ordering::Relaxed);
    }
}

fn handle_tcp(source: Ipv4, source_mac: Mac, our_ip: Ipv4, body: &[u8]) {
    let segment = match tcp::Segment::parse(source, our_ip, body) {
        Ok(segment) => segment,
        Err(_) => {
            TCP_INVALID.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    CACHE.lock().insert(source, source_mac, now_ms());
    sockfd::on_tcp(&segment);
}

fn send(frame: &[u8]) -> bool {
    let ok = e1000::transmit(frame);
    if !ok {
        TX_FAILED.fetch_add(1, Ordering::Relaxed);
    }
    ok
}

#[derive(Clone, Copy)]
pub struct PingReport {
    pub target: Ipv4,
    pub resolved: Option<Mac>,
    pub sent: usize,
    pub replies: usize,
    pub timeouts: usize,
    pub rtt_us: u64,
}

/// Resolve `target` over ARP, sending one request and polling until the reply
/// arrives or `timeout_ms` expires.
pub fn resolve(target: Ipv4, timeout_ms: u64) -> Option<Mac> {
    let now = now_ms();
    if let Some(mac) = CACHE.lock().lookup(target, now) {
        return Some(mac);
    }
    if !e1000::is_ready() {
        return None;
    }
    let config = *CONFIG.lock();
    let mut request = Packet::new();
    if !arp::write_request(&mut request, our_mac(), config.address, target) {
        return None;
    }
    if !send(request.as_slice()) {
        return None;
    }
    ARP_SENT.fetch_add(1, Ordering::Relaxed);
    let deadline = now.saturating_add(timeout_ms);
    let mut last_send = now;
    loop {
        let _ = poll();
        if let Some(mac) = CACHE.lock().lookup(target, now_ms()) {
            return Some(mac);
        }
        let now = now_ms();
        if now >= deadline {
            return None;
        }
        // A request sent right after bring-up can precede the emulated link
        // timer, and a real switch can drop one frame. Retry while the caller's
        // budget allows instead of giving up on the first loss.
        if now.saturating_sub(last_send) >= ARP_RETRY_MS {
            if !send(request.as_slice()) {
                return None;
            }
            ARP_SENT.fetch_add(1, Ordering::Relaxed);
            last_send = now;
        }
        core::hint::spin_loop();
    }
}

/// Send `count` echo requests and wait for the matching replies. Every wait is
/// bounded by `timeout_ms`, and the whole call by `count * timeout_ms`.
pub fn ping(target: Ipv4, count: usize, timeout_ms: u64) -> PingReport {
    let mut report = PingReport {
        target,
        resolved: None,
        sent: 0,
        replies: 0,
        timeouts: 0,
        rtt_us: u64::MAX,
    };
    let Some(target_mac) = resolve(target, timeout_ms) else {
        return report;
    };
    report.resolved = Some(target_mac);
    for sequence in 1..=count as u16 {
        PING_SEEN.store(0, Ordering::SeqCst);
        PING_SEQUENCE.store(sequence as u32, Ordering::SeqCst);
        let config = *CONFIG.lock();
        let mut frame = Packet::new();
        let built = ethernet::write(
            &mut frame,
            target_mac,
            our_mac(),
            ethernet::ETHERTYPE_IPV4,
        ) && ipv4::write(
            &mut frame,
            config.address,
            target,
            ipv4::PROTOC_ICMP,
            IP_TTL,
            next_identification(),
            icmp::HEADER_LEN + PING_PAYLOAD.len(),
        ) && icmp::write_request(&mut frame, PING_IDENTIFIER, sequence, PING_PAYLOAD)
            && frame.pad_to_min();
        if !built || !send(frame.as_slice()) {
            PING_SEQUENCE.store(0, Ordering::SeqCst);
            report.timeouts += 1;
            continue;
        }
        report.sent += 1;
        ICMP_SENT.fetch_add(1, Ordering::Relaxed);
        let start = now_us();
        let deadline = now_ms().saturating_add(timeout_ms);
        while now_ms() < deadline {
            let _ = poll();
            if PING_SEEN.load(Ordering::SeqCst) > 0 {
                break;
            }
            core::hint::spin_loop();
        }
        let elapsed = now_us().saturating_sub(start);
        if PING_SEEN.load(Ordering::SeqCst) > 0 {
            report.replies += 1;
            if elapsed < report.rtt_us {
                report.rtt_us = elapsed;
            }
        } else {
            report.timeouts += 1;
        }
        PING_SEQUENCE.store(0, Ordering::SeqCst);
    }
    report
}

#[derive(Clone, Copy)]
pub struct LiveReport {
    pub gateway: Ipv4,
    pub resolved: bool,
    pub sent: usize,
    pub replies: usize,
    pub timeouts: usize,
    pub rtt_us: u64,
    pub waited_ms: u64,
}

/// Bounded boot probe: resolve the gateway and ping it three times. Nothing is
/// faked; a missing reply is reported as a timeout. A silent link costs at most
/// `BOOT_ARP_TIMEOUT_MS` (1.5 s) because the pings are skipped when the gateway
/// did not answer; a gateway that resolves but does not reply costs
/// `BOOT_ARP_TIMEOUT_MS + 3 * BOOT_PING_TIMEOUT_MS` (3 s).
///
/// The ARP budget is 1.5 s rather than one round trip because the emulated NIC
/// reports link up before the host network stack accepts frames: QEMU drops the
/// first exchange for about a second after the driver sets `CTRL.SLU`. Measured
/// on QEMU 7.2, a single request with a 1 s budget never resolves, a 1.5 s budget
/// with a retry every 250 ms resolves on the fifth request.
pub const BOOT_ARP_TIMEOUT_MS: u64 = 1500;
pub const BOOT_PING_TIMEOUT_MS: u64 = 500;
pub const BOOT_PING_COUNT: usize = 3;

pub fn boot_probe() -> LiveReport {
    let config = *CONFIG.lock();
    let mut report = LiveReport {
        gateway: config.gateway,
        resolved: false,
        sent: 0,
        replies: 0,
        timeouts: 0,
        rtt_us: u64::MAX,
        waited_ms: 0,
    };
    let started = now_ms();
    if resolve(config.gateway, BOOT_ARP_TIMEOUT_MS).is_none() {
        report.waited_ms = now_ms().saturating_sub(started);
        return report;
    }
    report.resolved = true;
    let ping = ping(config.gateway, BOOT_PING_COUNT, BOOT_PING_TIMEOUT_MS);
    report.sent = ping.sent;
    report.replies = ping.replies;
    report.timeouts = ping.timeouts;
    report.rtt_us = ping.rtt_us;
    report.waited_ms = now_ms().saturating_sub(started);
    report
}

/// Malformed-input and bounds suite. Returns `(checks, failures)`.
///
/// The parser checks come from `tests::run`; the socket checks add one real UDP
/// datagram that is pushed through the IPv4 demultiplexer and read back from a
/// bound socket. Nothing here needs a device, and the two lines this prints are
/// the only place the boot log mentions the socket surface.
pub fn self_test() -> (usize, usize) {
    let (mut checks, mut failures) = tests::run();
    checks += 1;
    let (udp_sockets, tcp_sockets, listening) = sockfd::report();
    crate::kprintln!(
        "[net] socket     udp {}/{} tcp {}/{} | listening {} | descriptor binding pending",
        udp_sockets,
        socket::MAX_SOCKETS,
        tcp_sockets,
        socket::MAX_SOCKETS,
        listening
    );
    match sockfd::loopback_test() {
        Ok(bytes) => crate::kprintln!("[net] sock       udp loopback {} bytes: PASS", bytes),
        Err(error) => {
            failures += 1;
            crate::kprintln!("[ net ] FAIL       socket: udp loopback: {}", error.text());
        }
    }
    (checks, failures)
}

/// Feed one IPv4 payload through the real demultiplexer with a synthetic frame.
/// Used by the socket loopback check only; it never leaves the kernel.
pub fn inject_ipv4(payload: &[u8]) -> bool {
    let peer: Mac = [0x52, 0x54, 0x00, 0x00, 0x00, 0x02];
    let mut frame = Packet::new();
    let built = ethernet::write(&mut frame, ethernet::BROADCAST, peer, ethernet::ETHERTYPE_IPV4)
        && frame.push(payload)
        && frame.pad_to_min();
    if !built {
        return false;
    }
    handle_frame(frame.as_slice());
    true
}

pub fn mac_text(mac: Mac) -> alloc::string::String {
    alloc::format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0],
        mac[1],
        mac[2],
        mac[3],
        mac[4],
        mac[5]
    )
}

pub fn ip_text(ip: Ipv4) -> alloc::string::String {
    ipv4::format(ip)
}

pub fn parse_ip(text: &str) -> Option<Ipv4> {
    ipv4::parse_text(text)
}
