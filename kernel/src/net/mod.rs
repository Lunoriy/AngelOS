//! ANGEL NET — Ethernet, ARP, IPv4 and ICMP echo over one PCI Ethernet NIC.
//!
//! Scope of this slice: find a NIC during PCI enumeration, bring it up, and
//! speak Ethernet/ARP/IPv4/ICMP echo, UDP, TCP and DNS. UDP also carries the
//! DHCP client in [`dhcp`], which boot starts in the background. The socket
//! layer in [`socket`] exposes TCP, UDP and local socket pairs to Linux-ABI
//! processes. There is no IPv6 or general routing layer yet; off-subnet
//! traffic goes to the gateway.
//!
//! Receive is polled. Interrupts stay masked in the controller (`IMS = 0`) and
//! [`poll`] drains the ring on demand: the boot path is single-threaded, there is
//! no receive consumer thread yet, and an interrupt handler sharing the
//! descriptor ring needs a synchronisation layer that this slice does not have.
//! The cost is that an unsolicited frame waits until the next [`poll`] call; the
//! boot probe polls while it waits, so echo replies and ARP answers are handled
//! promptly.

pub mod arp;
pub mod config;
pub mod dhcp;
pub mod dns;
pub mod e1000;
pub mod e1000_ring;
pub mod ethernet;
pub mod icmp;
pub mod ipv4;
pub mod nic;
pub mod packet;
pub mod r8169;
pub mod r8169_core;
pub mod regs;
pub mod socket;
pub mod socket_core;
pub mod tcp;
pub mod tcp_core;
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
static ARP_LAST_REQUEST: SpinLock<(Ipv4, u64)> = SpinLock::new(([0, 0, 0, 0], u64::MAX));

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
static UDP_SENT: AtomicU64 = AtomicU64::new(0);
static UDP_RECEIVED: AtomicU64 = AtomicU64::new(0);
static UDP_DELIVERED: AtomicU64 = AtomicU64::new(0);
static UDP_INVALID: AtomicU64 = AtomicU64::new(0);
static TX_FAILED: AtomicU64 = AtomicU64::new(0);
static IDENTIFICATION: AtomicU32 = AtomicU32::new(1);
static LAST_BACKGROUND_MS: AtomicU64 = AtomicU64::new(0);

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
    pub vendor: u16,
    pub device_id: u16,
    pub driver: &'static str,
    pub model: &'static str,
    pub bar: u64,
    pub mac: Mac,
    pub link: bool,
    pub rx_count: usize,
    pub tx_count: usize,
    pub config: Config,
    pub error: &'static str,
}

/// Active driver family, set once by [`init`]. All send/receive paths go through
/// this dispatch layer, so ARP, IPv4, ICMP, UDP, DHCP, DNS and TCP do not know
/// which controller is present.
static ACTIVE: SpinLock<Option<nic::DriverKind>> = SpinLock::new(None);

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
    pub udp_sent: u64,
    pub udp_received: u64,
    pub udp_delivered: u64,
    pub udp_invalid: u64,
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
        udp_sent: UDP_SENT.load(Ordering::Relaxed),
        udp_received: UDP_RECEIVED.load(Ordering::Relaxed),
        udp_delivered: UDP_DELIVERED.load(Ordering::Relaxed),
        udp_invalid: UDP_INVALID.load(Ordering::Relaxed),
        tx_failed: TX_FAILED.load(Ordering::Relaxed),
    }
}

/// Find and start a supported controller, then load the address. This runs once
/// after the store and VFS are up, so `/etc/network.conf` can be read.
pub fn init() -> Report {
    let config = config::load();
    *CONFIG.lock() = config;
    *ACTIVE.lock() = None;
    let mut report = Report {
        found: false,
        ready: false,
        bus: 0,
        device: 0,
        function: 0,
        vendor: 0,
        device_id: 0,
        driver: "none",
        model: "none",
        bar: 0,
        mac: [0; 6],
        link: false,
        rx_count: 0,
        tx_count: 0,
        config,
        error: "",
    };
    for index in 0..crate::pci::MAX_DEVICES {
        let Some(device) = crate::pci::device(index) else {
            break;
        };
        let Some(entry) = nic::select(
            device.vendor,
            device.device_id,
            device.class,
            device.subclass,
        ) else {
            continue;
        };
        // A machine can have several supported adapters. Keep trying when
        // firmware left one without a usable MMIO BAR or reset capability.
        report.found = true;
        report.bus = device.bus;
        report.device = device.device;
        report.function = device.function;
        report.vendor = device.vendor;
        report.device_id = device.device_id;
        report.driver = entry.driver.name();
        report.model = entry.name;
        match entry.driver {
            nic::DriverKind::E1000 => {
                let found = e1000::init(&device);
                report.ready = found.ready;
                report.bar = found.bar;
                report.mac = found.mac;
                report.link = found.link;
                report.rx_count = found.rx_ring;
                report.tx_count = found.tx_ring;
                report.error = found.error;
            }
            nic::DriverKind::E1000E => {
                let found = e1000::init_e1000e(&device);
                report.ready = found.ready;
                report.bar = found.bar;
                report.mac = found.mac;
                report.link = found.link;
                report.rx_count = found.rx_ring;
                report.tx_count = found.tx_ring;
                report.error = found.error;
            }
            nic::DriverKind::R8169 => {
                let found = r8169::init(&device);
                report.ready = found.ready;
                report.bar = found.bar;
                report.mac = found.mac;
                report.link = found.link;
                report.rx_count = found.rx_ring;
                report.tx_count = found.tx_ring;
                report.error = found.error;
            }
        }
        if report.ready {
            *ACTIVE.lock() = Some(entry.driver);
            return report;
        }
    }
    if !report.found {
        report.error = "no supported NIC (Intel e1000/e1000e, Realtek r8169) in the PCI table";
    }
    report
}

/// Re-read `/etc/network.conf` and adopt it without touching the descriptor
/// rings. Returns the active configuration.
pub fn reload() -> Config {
    let config = config::load();
    *CONFIG.lock() = config;
    CACHE.lock().clear();
    config
}

pub fn configuration() -> Config {
    *CONFIG.lock()
}

/// Adopt a configuration that did not come from `/etc/network.conf`: a DHCP
/// lease or the link-local fallback. One entry point, one store, so ARP, IPv4
/// and DNS read the address through [`configuration`] either way.
pub fn adopt(config: Config) -> Config {
    *CONFIG.lock() = config;
    CACHE.lock().clear();
    config
}

/// Set the active DNS server by hand. The server goes first and stays marked
/// `dns_manual`; the previous servers remain listed behind it. `0.0.0.0`
/// disables DNS, as in `config.rs`.
pub fn set_dns_server(server: Ipv4) -> Config {
    let mut guard = CONFIG.lock();
    let mut config = *guard;
    config.dns = server;
    config.dns_manual = true;
    if server != [0, 0, 0, 0] {
        let mut servers = [[0, 0, 0, 0]; config::MAX_DNS];
        let mut count = 0usize;
        servers[count] = server;
        count += 1;
        for slot in 0..config.dns_count.min(config::MAX_DNS as u8) as usize {
            let address = config.dns_servers[slot];
            if address == [0, 0, 0, 0] || address == server {
                continue;
            }
            if count >= config::MAX_DNS {
                break;
            }
            servers[count] = address;
            count += 1;
        }
        config.dns_servers = servers;
        config.dns_count = count as u8;
    }
    *guard = config;
    drop(guard);
    dns::clear_cache();
    config
}

fn active_driver() -> Option<nic::DriverKind> {
    *ACTIVE.lock()
}

/// Active driver family name, or `none` before [`init`].
pub fn driver_name() -> &'static str {
    match active_driver() {
        Some(kind) => kind.name(),
        None => "none",
    }
}

pub fn ready() -> bool {
    match active_driver() {
        Some(nic::DriverKind::E1000) | Some(nic::DriverKind::E1000E) => e1000::is_ready(),
        Some(nic::DriverKind::R8169) => r8169::is_ready(),
        None => false,
    }
}

/// Physical link state from the NIC driver, as the last bring-up found it.
/// False when no controller is ready.
pub fn link() -> bool {
    match active_driver() {
        Some(nic::DriverKind::E1000) | Some(nic::DriverKind::E1000E) => e1000::stats().link,
        Some(nic::DriverKind::R8169) => r8169::stats().link,
        None => false,
    }
}

fn our_mac() -> Mac {
    match active_driver() {
        Some(nic::DriverKind::E1000) | Some(nic::DriverKind::E1000E) => e1000::mac(),
        Some(nic::DriverKind::R8169) => r8169::mac(),
        None => [0; 6],
    }
}

/// The active controller MAC address. Public for the browser wire adapter.
pub fn mac_address() -> Mac {
    our_mac()
}

/// Pull one raw frame from the active controller. Public so the browser TCP
/// client uses the same driver abstraction as the kernel stack.
pub fn receive_frame(out: &mut Packet) -> Option<usize> {
    match active_driver() {
        Some(nic::DriverKind::E1000) | Some(nic::DriverKind::E1000E) => e1000::receive(out),
        Some(nic::DriverKind::R8169) => r8169::receive(out),
        None => None,
    }
}

/// Send one raw Ethernet frame through the active controller.
pub fn transmit_frame(frame: &[u8]) -> bool {
    match active_driver() {
        Some(nic::DriverKind::E1000) | Some(nic::DriverKind::E1000E) => e1000::transmit(frame),
        Some(nic::DriverKind::R8169) => r8169::transmit(frame),
        None => false,
    }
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

/// Drain up to [`POLL_BATCH`] received frames, then advance the DNS client
/// state machine. Returns how many frames were handled.
pub fn poll() -> usize {
    let mut packet = Packet::new();
    let mut handled = 0usize;
    while handled < POLL_BATCH {
        match receive_frame(&mut packet) {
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
    let now = now_ms();
    dns::tick(now);
    dhcp::tick(now);
    socket::tick();
    handled
}

/// Drive the polled stack from input wait loops (login, shell and UI). The
/// DHCP client and the DNS state machine advance there without blocking boot.
/// Calls are throttled to one poll per 10 ms so a tight UI loop does not read
/// the NIC registers on every spin.
pub fn background_tick() {
    if !ready() {
        return;
    }
    let now = now_ms();
    let last = LAST_BACKGROUND_MS.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < 10 {
        return;
    }
    LAST_BACKGROUND_MS.store(now, Ordering::Relaxed);
    let _ = poll();
}

/// One network tick: drain the receive ring and drive the DNS state machine
/// through [`poll`]. The shell's wait loop calls this so a query never blocks
/// on a raw receive or transmit operation.
pub fn tick() -> usize {
    poll()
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
    if header.protocol == ipv4::PROTOC_UDP {
        // The DHCP client is the one UDP listener that reads broadcasts: a reply
        // is addressed to this machine only after it owns an address, so the
        // datagram is handed over before the destination check. The DNS client
        // sees the unicast datagrams below, through [`handle_udp`].
        dhcp::handle_datagram(body, header.source, header.destination);
    }
    let config = *CONFIG.lock();
    if header.destination != config.address {
        IPV4_NOT_OURS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // Learn the sender's MAC for every IPv4 frame we accept; TCP replies to a
    // just-arrived SYN must find the peer in the cache.
    CACHE.lock().insert(header.source, source_mac, now_ms());
    match header.protocol {
        ipv4::PROTOC_ICMP => {}
        ipv4::PROTOC_UDP => {
            handle_udp(header.source, body);
            return;
        }
        ipv4::PROTOC_TCP => {
            socket::handle_segment(header.source, body);
            return;
        }
        _ => {
            IPV4_UNSUPPORTED.fetch_add(1, Ordering::Relaxed);
            return;
        }
    }
    let echo = match icmp::parse(body) {
        Ok(echo) => echo,
        Err(_) => {
            ICMP_INVALID.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    CACHE.lock().insert(header.source, source_mac, now_ms());
    if echo.kind == icmp::ECHO_REQUEST {
        ICMP_REQUESTS.fetch_add(1, Ordering::Relaxed);
        let mut reply = Packet::new();
        let body_len = icmp::HEADER_LEN + echo.payload_len;
        let built = ethernet::write(
            &mut reply,
            source_mac,
            our_mac(),
            ethernet::ETHERTYPE_IPV4,
        ) && ipv4::write(
            &mut reply,
            config.address,
            header.source,
            ipv4::PROTOC_ICMP,
            IP_TTL,
            next_identification(),
            body_len,
        ) && icmp::write_reply(&mut reply, body)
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

/// One received datagram. The DNS client is the listener here; DHCP datagrams
/// were already taken by [`dhcp::handle_datagram`], and a datagram for another
/// port or from another source port is counted and dropped.
fn handle_udp(source: Ipv4, payload: &[u8]) {
    let config = *CONFIG.lock();
    match udp::parse(payload, source, config.address) {
        Ok((datagram, body)) => {
            UDP_RECEIVED.fetch_add(1, Ordering::Relaxed);
            let mut delivered = false;
            if datagram.source_port == dns::SERVER_PORT
                && dns::receive(source, datagram.destination_port, body)
            {
                delivered = true;
            }
            if socket::handle_udp(
                source,
                datagram.source_port,
                datagram.destination_port,
                body,
            ) {
                delivered = true;
            }
            if delivered {
                UDP_DELIVERED.fetch_add(1, Ordering::Relaxed);
            }
        }
        Err(_) => {
            UDP_INVALID.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn send(frame: &[u8]) -> bool {
    let ok = transmit_frame(frame);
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
    if !ready() {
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

/// ARP budget for one blocking datagram, the same as the boot probe's.
pub const UDP_ARP_TIMEOUT_MS: u64 = 1500;

/// Outcome of the non-blocking UDP transmit used by the DNS state machine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UdpSend {
    /// The frame left the controller.
    Sent,
    /// The ARP entry is not ready yet; an ARP request was sent and the caller
    /// should try again on the next network tick.
    Pending,
    /// No adapter, no room in the frame or a failed transmit.
    Failed,
}

/// Next hop for a destination: the destination itself on the local subnet,
/// otherwise the configured gateway. There is no routing table beyond this.
fn next_hop(destination: Ipv4, config: &Config) -> Ipv4 {
    if destination == [255, 255, 255, 255] {
        return destination;
    }
    if destination == config.address || ipv4::same_subnet(config.address, destination, config.prefix)
    {
        destination
    } else {
        config.gateway
    }
}

/// Next hop for an off-subnet destination: the gateway, or the destination
/// itself on the local subnet. The caller resolves this address over ARP and
/// still puts `destination` in the IPv4 header.
pub fn route(destination: Ipv4) -> Ipv4 {
    let config = *CONFIG.lock();
    next_hop(destination, &config)
}

/// Send one already-built TCP segment over the Ethernet/IPv4 path. The next
/// hop must already be cached; a missing entry sends an ARP request and returns
/// false so the socket layer can retry without blocking inside `poll`.
pub(crate) fn tcp_send_frame(local_ip: Ipv4, remote_ip: Ipv4, segment: &[u8]) -> bool {
    if !ready() {
        return false;
    }
    let config = *CONFIG.lock();
    let source_ip = if local_ip == [0, 0, 0, 0] {
        config.address
    } else {
        local_ip
    };
    let target_ip = next_hop(remote_ip, &config);
    let now = now_ms();
    let target_mac = match CACHE.lock().lookup(target_ip, now) {
        Some(mac) => mac,
        None => {
            let _ = request_arp(target_ip, &config);
            return false;
        }
    };
    let mut frame = Packet::new();
    let built = ethernet::write(
        &mut frame,
        target_mac,
        our_mac(),
        ethernet::ETHERTYPE_IPV4,
    ) && ipv4::write(
        &mut frame,
        source_ip,
        remote_ip,
        ipv4::PROTOC_TCP,
        IP_TTL,
        next_identification(),
        segment.len(),
    ) && frame.push(segment)
        && frame.pad_to_min();
    if !built {
        return false;
    }
    send(frame.as_slice())
}

fn transmit_udp(
    target_mac: Mac,
    destination: Ipv4,
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> bool {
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
        destination,
        ipv4::PROTOC_UDP,
        IP_TTL,
        next_identification(),
        udp::HEADER_LEN + payload.len(),
    ) && udp::write(
        &mut frame,
        config.address,
        destination,
        source_port,
        destination_port,
        payload,
    ) && frame.pad_to_min();
    if !built {
        return false;
    }
    UDP_SENT.fetch_add(1, Ordering::Relaxed);
    send(frame.as_slice())
}

fn request_arp(target: Ipv4, config: &Config) -> bool {
    let now = now_ms();
    {
        let mut last = ARP_LAST_REQUEST.lock();
        if last.0 == target && last.1 != u64::MAX && now.saturating_sub(last.1) < ARP_RETRY_MS
        {
            return true;
        }
        *last = (target, now);
    }
    let mut request = Packet::new();
    if !arp::write_request(&mut request, our_mac(), config.address, target) {
        return false;
    }
    if !send(request.as_slice()) {
        return false;
    }
    ARP_SENT.fetch_add(1, Ordering::Relaxed);
    true
}

/// Send one UDP datagram without waiting for ARP. The DNS client uses this
/// from its state machine so the shell's wait loop stays bounded and can poll
/// the receive ring between ticks.
pub fn udp_try_send(
    destination: Ipv4,
    destination_port: u16,
    source_port: u16,
    payload: &[u8],
) -> UdpSend {
    if !ready() {
        return UdpSend::Failed;
    }
    let config = *CONFIG.lock();
    let target = next_hop(destination, &config);
    let now = now_ms();
    if let Some(mac) = CACHE.lock().lookup(target, now) {
        return if transmit_udp(mac, destination, source_port, destination_port, payload) {
            UdpSend::Sent
        } else {
            UdpSend::Failed
        };
    }
    if request_arp(target, &config) {
        UdpSend::Pending
    } else {
        UdpSend::Failed
    }
}

/// Send one UDP datagram to `destination`. The frame is built here, not by the
/// caller: Ethernet, IPv4 and UDP in one packet, then one transmit. Returns
/// whether the frame left the controller; an address that does not resolve over
/// ARP and a failed transmit both return `false`.
pub fn udp_send(
    destination: Ipv4,
    destination_port: u16,
    source_port: u16,
    payload: &[u8],
) -> bool {
    if !ready() {
        return false;
    }
    let config = *CONFIG.lock();
    let target_ip = next_hop(destination, &config);
    let Some(target) = resolve(target_ip, UDP_ARP_TIMEOUT_MS) else {
        return false;
    };
    transmit_udp(target, destination, source_port, destination_port, payload)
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
pub fn self_test() -> (usize, usize) {
    tests::run()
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
