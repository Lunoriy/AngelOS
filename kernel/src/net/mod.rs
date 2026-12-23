//! ANGEL NET — Ethernet, ARP, IPv4/IPv6, ICMP/ICMPv6 over a PCI Ethernet NIC.
//!
//! Scope of this slice: find a supported NIC (Intel e1000/e1000e, Realtek
//! r8169) during PCI enumeration, bring it up, and speak Ethernet/ARP/IPv4/ICMP
//! echo/UDP/DNS next to Ethernet/NDP/IPv6/ICMPv6. UDP also carries the DHCP
//! client in [`dhcp`]. The IPv6 side has a link-local address from the MAC, one
//! global address from the store or from a router advertisement, duplicate
//! address detection, a timed neighbor table, echo replies, and TCP/UDP codecs
//! that share the IPv4 state machines without mixing address families.
//!
//! Receive is polled. Interrupts stay masked in the controller (`IMS = 0`) and
//! [`poll`] drains the ring on demand: the boot path is single-threaded, there is
//! no receive consumer thread yet, and an interrupt handler sharing the
//! descriptor ring needs a synchronisation layer that this slice does not have.
//! The cost is that an unsolicited frame waits until the next [`poll`] call; the
//! boot probe polls while it waits, so echo replies and ARP/NDP answers are
//! handled promptly.

pub mod arp;
pub mod config;
pub mod dhcp;
pub mod dns;
pub mod e1000;
pub mod e1000_ring;
pub mod ethernet;
pub mod icmp;
pub mod icmpv6;
pub mod ipv4;
pub mod neighbor;
pub mod nic;
pub mod ipv6;
pub mod ndp;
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
pub use ipv6::Ipv6;
pub use packet::Packet;

/// Identifier used for our own echo requests, "AN".
pub const PING_IDENTIFIER: u16 = 0x414E;
const PING_PAYLOAD: &[u8] = b"ANGEL";
const IP_TTL: u8 = 64;
const POLL_BATCH: usize = 64;
/// Resend an unresolved request this often until the caller's deadline.
const ARP_RETRY_MS: u64 = 250;
const ND_RETRY_MS: u64 = 250;
const RS_MAX_ATTEMPTS: u32 = 8;
/// Time duplicate address detection waits for a conflicting reply.
pub const DAD_WAIT_MS: u64 = 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DadState {
    Idle,
    Tentative,
    Ready,
    Duplicate,
}

#[derive(Clone, Copy)]
struct Ipv6State {
    mac: Mac,
    link_local: Ipv6,
    dad: DadState,
    dad_deadline_ms: u64,
    rs_attempts: u32,
    last_rs_ms: u64,
    ra_received: bool,
    ra_global: Option<Ipv6>,
    ra_prefix: Option<(Ipv6, u8)>,
    ra_router: Option<Ipv6>,
    ra_lifetime: u16,
}

const IPV6_DEFAULT: Ipv6State = Ipv6State {
    mac: [0; 6],
    link_local: [0; 16],
    dad: DadState::Idle,
    dad_deadline_ms: 0,
    rs_attempts: 0,
    last_rs_ms: 0,
    ra_received: false,
    ra_global: None,
    ra_prefix: None,
    ra_router: None,
    ra_lifetime: 0,
};

static CONFIG: SpinLock<Config> = SpinLock::new(config::DEFAULT);
static CACHE: SpinLock<arp::Cache> = SpinLock::new(arp::Cache::new());
static NEIGHBORS: SpinLock<neighbor::Cache> = SpinLock::new(neighbor::Cache::new());
static IPV6_STATE: SpinLock<Ipv6State> = SpinLock::new(IPV6_DEFAULT);
static ARP_LAST_REQUEST: SpinLock<(Ipv4, u64)> = SpinLock::new(([0, 0, 0, 0], u64::MAX));
static ND_LAST_REQUEST: SpinLock<(Ipv6, u64)> = SpinLock::new(([0; 16], u64::MAX));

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
static IPV6_FRAMES: AtomicU64 = AtomicU64::new(0);
static IPV6_INVALID: AtomicU64 = AtomicU64::new(0);
static IPV6_NOT_OURS: AtomicU64 = AtomicU64::new(0);
static ND_NS_SENT: AtomicU64 = AtomicU64::new(0);
static ND_NA_SENT: AtomicU64 = AtomicU64::new(0);
static ND_NA_RECEIVED: AtomicU64 = AtomicU64::new(0);
static ND_RA_RECEIVED: AtomicU64 = AtomicU64::new(0);
static ND_DAD_SENT: AtomicU64 = AtomicU64::new(0);
static ND_DAD_PASSED: AtomicU64 = AtomicU64::new(0);
static ND_DAD_CONFLICTS: AtomicU64 = AtomicU64::new(0);
static ND_RS_SENT: AtomicU64 = AtomicU64::new(0);
static ICMPV6_REQUESTS: AtomicU64 = AtomicU64::new(0);
static ICMPV6_SENT: AtomicU64 = AtomicU64::new(0);
static ICMPV6_REPLIES: AtomicU64 = AtomicU64::new(0);
static ICMPV6_ERRORS: AtomicU64 = AtomicU64::new(0);
static ICMPV6_INVALID: AtomicU64 = AtomicU64::new(0);
static UDP6_SENT: AtomicU64 = AtomicU64::new(0);
static UDP6_RECEIVED: AtomicU64 = AtomicU64::new(0);

static PING_SEQUENCE: AtomicU32 = AtomicU32::new(0);
static PING_SEEN: AtomicU64 = AtomicU64::new(0);
static PING6_SEQUENCE: AtomicU32 = AtomicU32::new(0);
static PING6_SEEN: AtomicU64 = AtomicU64::new(0);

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
    pub ipv6_frames: u64,
    pub ipv6_invalid: u64,
    pub ipv6_not_ours: u64,
    pub nd_ns_sent: u64,
    pub nd_na_sent: u64,
    pub nd_na_received: u64,
    pub nd_ra_received: u64,
    pub icmpv6_requests: u64,
    pub icmpv6_replies: u64,
    pub icmpv6_errors: u64,
    pub udp6_sent: u64,
    pub udp6_received: u64,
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
        ipv6_frames: IPV6_FRAMES.load(Ordering::Relaxed),
        ipv6_invalid: IPV6_INVALID.load(Ordering::Relaxed),
        ipv6_not_ours: IPV6_NOT_OURS.load(Ordering::Relaxed),
        nd_ns_sent: ND_NS_SENT.load(Ordering::Relaxed),
        nd_na_sent: ND_NA_SENT.load(Ordering::Relaxed),
        nd_na_received: ND_NA_RECEIVED.load(Ordering::Relaxed),
        nd_ra_received: ND_RA_RECEIVED.load(Ordering::Relaxed),
        icmpv6_requests: ICMPV6_REQUESTS.load(Ordering::Relaxed),
        icmpv6_replies: ICMPV6_REPLIES.load(Ordering::Relaxed),
        icmpv6_errors: ICMPV6_ERRORS.load(Ordering::Relaxed),
        udp6_sent: UDP6_SENT.load(Ordering::Relaxed),
        udp6_received: UDP6_RECEIVED.load(Ordering::Relaxed),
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
            ipv6_init(report.mac);
            report_boot_probe6();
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
    NEIGHBORS.lock().clear();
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
    ipv6_tick(now);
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

/// TCP payloads for the browser client that another reader took off the ring:
/// the shell, the desktop and the browser thread all drain the same controller.
static STRAY: SpinLock<alloc::collections::VecDeque<(Ipv4, alloc::vec::Vec<u8>)>> = SpinLock::new(alloc::collections::VecDeque::new());
/// Browser connections that are open right now.
static STRAY_USERS: AtomicU32 = AtomicU32::new(0);
/// Local ports of the browser client start here.
pub const DIRECT_PORTS: u16 = 50_000;

/// Announce or end the use of [`take_stray`].
pub fn keep_stray(on: bool) {
    if on { STRAY_USERS.fetch_add(1, Ordering::AcqRel); return; }
    if STRAY_USERS.fetch_sub(1, Ordering::AcqRel) == 1 { STRAY.lock().clear(); }
}

/// Next TCP segment from `peer` that another reader received.
pub fn take_stray(peer: Ipv4) -> Option<alloc::vec::Vec<u8>> {
    let mut queue = STRAY.lock();
    let index = queue.iter().position(|(source, _)| *source == peer)?;
    queue.remove(index).map(|(_, segment)| segment)
}

pub(crate) fn handle_frame(frame: &[u8]) {
    let header = match ethernet::parse(frame) {
        Ok(header) => header,
        Err(_) => {
            RX_DROPPED.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    let unicast_for_us = ethernet::is_unicast_for(&header.destination, &our_mac());
    let broadcast = ethernet::is_broadcast(&header.destination);
    let multicast = ethernet::is_multicast(&header.destination);
    let payload = &frame[ethernet::HEADER_LEN..];
    match header.ethertype {
        ethernet::ETHERTYPE_ARP => {
            if !unicast_for_us && !broadcast {
                RX_FILTERED.fetch_add(1, Ordering::Relaxed);
                return;
            }
            handle_arp(header.source, payload);
        }
        ethernet::ETHERTYPE_IPV4 => {
            if !unicast_for_us && !broadcast {
                RX_FILTERED.fetch_add(1, Ordering::Relaxed);
                return;
            }
            handle_ipv4(header.source, payload);
        }
        ethernet::ETHERTYPE_IPV6 => {
            if !unicast_for_us && !multicast {
                RX_FILTERED.fetch_add(1, Ordering::Relaxed);
                return;
            }
            handle_ipv6(header.source, payload);
        }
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
            let port = if body.len() >= 4 { u16::from_be_bytes([body[2], body[3]]) } else { 0 };
            if port >= DIRECT_PORTS && STRAY_USERS.load(Ordering::Acquire) > 0 {
                let segment = body.to_vec();
                let mut queue = STRAY.lock();
                if queue.len() < 128 { queue.push_back((header.source, segment)); }
                return;
            }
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

// --- IPv6, Neighbor Discovery and ICMPv6 ---------------------------------

fn ipv6_init(mac: Mac) {
    let link_local = ipv6::link_local(mac);
    let now = now_ms();
    {
        let mut state = IPV6_STATE.lock();
        *state = Ipv6State {
            mac,
            link_local,
            dad: DadState::Tentative,
            dad_deadline_ms: now.saturating_add(DAD_WAIT_MS),
            rs_attempts: 0,
            last_rs_ms: 0,
            ra_received: false,
            ra_global: None,
            ra_prefix: None,
            ra_router: None,
            ra_lifetime: 0,
        };
    }
    let mut packet = Packet::new();
    if ndp::write_neighbor_solicitation(
        &mut packet,
        mac,
        ipv6::UNSPECIFIED,
        link_local,
        false,
    ) && send(packet.as_slice())
    {
        ND_DAD_SENT.fetch_add(1, Ordering::Relaxed);
    }
}

fn ipv6_tick(now: u64) {
    let config = *CONFIG.lock();
    let mut send_rs: Option<(Mac, Ipv6)> = None;
    {
        let mut state = IPV6_STATE.lock();
        if state.dad == DadState::Tentative && now >= state.dad_deadline_ms {
            state.dad = DadState::Ready;
            ND_DAD_PASSED.fetch_add(1, Ordering::Relaxed);
        }
        if state.dad == DadState::Ready {
            let wants_router = config.ipv6.is_none() || config.ipv6_gateway.is_none();
            if wants_router
                && !state.ra_received
                && state.rs_attempts < RS_MAX_ATTEMPTS
                && (state.rs_attempts == 0
                    || now.saturating_sub(state.last_rs_ms) >= ND_RETRY_MS)
            {
                state.rs_attempts += 1;
                state.last_rs_ms = now;
                send_rs = Some((state.mac, state.link_local));
            }
        }
    }
    if let Some((mac, link_local)) = send_rs {
        let mut packet = Packet::new();
        if ndp::write_router_solicitation(&mut packet, mac, link_local)
            && send(packet.as_slice())
        {
            ND_RS_SENT.fetch_add(1, Ordering::Relaxed);
        }
    }
    let _ = NEIGHBORS.lock().expire(now);
}

/// Wait until duplicate address detection has finished. Returns the link-local
/// address only when DAD passed; a duplicate or a timeout returns `None`.
pub fn ensure_ipv6_link_local(timeout_ms: u64) -> Option<Ipv6> {
    let deadline = now_ms().saturating_add(timeout_ms);
    loop {
        {
            let state = IPV6_STATE.lock();
            match state.dad {
                DadState::Ready => return Some(state.link_local),
                DadState::Duplicate | DadState::Idle => return None,
                DadState::Tentative => {}
            }
        }
        if now_ms() >= deadline {
            return None;
        }
        let _ = poll();
        core::hint::spin_loop();
    }
}

/// The ready link-local address, or `None` while DAD is still running or failed.
pub fn ipv6_link_local() -> Option<Ipv6> {
    let state = IPV6_STATE.lock();
    if state.dad == DadState::Ready {
        Some(state.link_local)
    } else {
        None
    }
}

/// The configured link-local address even before DAD passes, for status text.
pub fn ipv6_link_local_configured() -> Option<Ipv6> {
    let state = IPV6_STATE.lock();
    if state.dad == DadState::Idle {
        None
    } else {
        Some(state.link_local)
    }
}

pub fn ipv6_dad_text() -> &'static str {
    match IPV6_STATE.lock().dad {
        DadState::Idle => "not started",
        DadState::Tentative => "pending",
        DadState::Ready => "passed",
        DadState::Duplicate => "duplicate address",
    }
}

fn ipv6_dad_ready() -> bool {
    IPV6_STATE.lock().dad == DadState::Ready
}

pub fn ipv6_global() -> Option<Ipv6> {
    let config = *CONFIG.lock();
    let state = IPV6_STATE.lock();
    if state.dad != DadState::Ready {
        return None;
    }
    config.ipv6.or(state.ra_global)
}

/// Anchor address and prefix length used to decide whether a destination is
/// on-link.
pub fn ipv6_global_prefix() -> Option<(Ipv6, u8)> {
    let config = *CONFIG.lock();
    let state = IPV6_STATE.lock();
    if state.dad != DadState::Ready {
        return None;
    }
    if let Some(address) = config.ipv6 {
        Some((address, config.ipv6_prefix))
    } else {
        state.ra_prefix
    }
}

pub fn ipv6_global_source() -> &'static str {
    let config = *CONFIG.lock();
    if config.ipv6.is_some() {
        "static config"
    } else if IPV6_STATE.lock().ra_global.is_some() {
        "router advertisement"
    } else {
        "none"
    }
}

pub fn ipv6_router() -> Option<Ipv6> {
    let config = *CONFIG.lock();
    if config.ipv6_gateway.is_some() {
        return config.ipv6_gateway;
    }
    let state = IPV6_STATE.lock();
    if state.dad != DadState::Ready {
        return None;
    }
    state.ra_router
}

pub fn ipv6_router_source() -> &'static str {
    let config = *CONFIG.lock();
    if config.ipv6_gateway.is_some() {
        "static config"
    } else if IPV6_STATE.lock().ra_router.is_some() {
        "router advertisement"
    } else {
        "none"
    }
}

pub fn has_global_ipv6() -> bool {
    ipv6_global().is_some()
}

#[derive(Clone, Copy)]
pub struct NeighborRow {
    pub address: Ipv6,
    pub mac: Mac,
    pub expires_in_ms: u64,
}

pub fn ipv6_neighbor_table() -> [Option<NeighborRow>; neighbor::MAX_ENTRIES] {
    let now = now_ms();
    let cache = NEIGHBORS.lock();
    let mut rows = [None; neighbor::MAX_ENTRIES];
    for (index, row) in rows.iter_mut().enumerate() {
        if let Some((address, mac, expires_in_ms)) = cache.at(index, now) {
            *row = Some(NeighborRow {
                address,
                mac,
                expires_in_ms,
            });
        }
    }
    rows
}

fn ipv6_destination_is_ours(destination: Ipv6) -> bool {
    let config = *CONFIG.lock();
    let state = IPV6_STATE.lock();
    if state.dad != DadState::Ready {
        return false;
    }
    if destination == state.link_local {
        return true;
    }
    config.ipv6.or(state.ra_global) == Some(destination)
}

fn ipv6_multicast_is_ours(destination: Ipv6) -> bool {
    let config = *CONFIG.lock();
    let state = IPV6_STATE.lock();
    if state.dad == DadState::Idle {
        return false;
    }
    if destination == ipv6::ALL_NODES {
        return true;
    }
    if ipv6::solicited_node_multicast(&state.link_local) == destination {
        return true;
    }
    if let Some(global) = config.ipv6.or(state.ra_global) {
        if ipv6::solicited_node_multicast(&global) == destination {
            return true;
        }
    }
    false
}

fn ipv6_source_for(destination: Ipv6) -> Option<Ipv6> {
    let link_local = ipv6_link_local()?;
    if ipv6::is_multicast(&destination) || ipv6::is_link_local(&destination) {
        Some(link_local)
    } else {
        ipv6_global()
    }
}

fn ipv6_next_hop(destination: Ipv6) -> Option<Ipv6> {
    if ipv6::is_multicast(&destination) || ipv6::is_link_local(&destination) {
        return Some(destination);
    }
    if let (Some(address), Some((anchor, prefix_len))) =
        (ipv6_global(), ipv6_global_prefix())
    {
        if address == destination || ipv6::same_subnet(anchor, destination, prefix_len) {
            return Some(destination);
        }
    }
    ipv6_router()
}

fn handle_ipv6(source_mac: Mac, payload: &[u8]) {
    let parsed = match ipv6::parse(payload) {
        Ok(parsed) => parsed,
        Err(failure) => {
            IPV6_INVALID.fetch_add(1, Ordering::Relaxed);
            if let ipv6::ParseKind::UnknownNextHeader { pointer, .. } = failure.kind {
                send_parameter_problem(source_mac, payload, pointer);
            }
            return;
        }
    };
    IPV6_FRAMES.fetch_add(1, Ordering::Relaxed);
    let header = parsed.header;
    if header.hop_limit == 0 {
        IPV6_INVALID.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let destination = header.destination;
    let ours_unicast = ipv6_destination_is_ours(destination);
    let ours_multicast =
        ipv6::is_multicast(&destination) && ipv6_multicast_is_ours(destination);
    if !ours_unicast && !ours_multicast {
        IPV6_NOT_OURS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if !ipv6::is_unspecified(&header.source) && !ipv6::is_multicast(&header.source) {
        NEIGHBORS
            .lock()
            .insert(header.source, source_mac, now_ms());
    }
    match parsed.next_header {
        ipv6::NEXT_HEADER_ICMPV6 => handle_icmpv6(source_mac, &header, parsed.upper),
        ipv6::NEXT_HEADER_UDP => handle_udp_v6(&header, parsed.upper),
        ipv6::NEXT_HEADER_TCP => {
            socket::handle_segment_v6(header.source, destination, parsed.upper)
        }
        _ => {}
    }
}

fn send_parameter_problem(source_mac: Mac, packet: &[u8], pointer: u32) {
    if packet.len() < ipv6::HEADER_LEN || packet[0] >> 4 != 6 {
        return;
    }
    let mut original_source = [0u8; 16];
    original_source.copy_from_slice(&packet[8..24]);
    let mut original_destination = [0u8; 16];
    original_destination.copy_from_slice(&packet[24..40]);
    if ipv6::is_unspecified(&original_source) || ipv6::is_multicast(&original_source) {
        return;
    }
    let source = if ipv6_destination_is_ours(original_destination) {
        original_destination
    } else if let Some(link_local) = ipv6_link_local() {
        link_local
    } else {
        return;
    };
    let payload_len = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let total = (ipv6::HEADER_LEN + payload_len).min(packet.len());
    let invoking = &packet[..total];
    NEIGHBORS
        .lock()
        .insert(original_source, source_mac, now_ms());
    let body_len = icmpv6::parameter_problem_len(invoking.len());
    let mut frame = Packet::new();
    let built = ethernet::write(
        &mut frame,
        source_mac,
        our_mac(),
        ethernet::ETHERTYPE_IPV6,
    ) && ipv6::write(
        &mut frame,
        source,
        original_source,
        ipv6::NEXT_HEADER_ICMPV6,
        ipv6::HOP_LIMIT,
        body_len,
    ) && icmpv6::write_parameter_problem(
        &mut frame,
        source,
        original_source,
        icmpv6::PARAM_PROBLEM_UNRECOGNIZED_NEXT_HEADER,
        pointer,
        invoking,
    ) && frame.pad_to_min();
    if built && send(frame.as_slice()) {
        ICMPV6_ERRORS.fetch_add(1, Ordering::Relaxed);
    }
}

fn handle_icmpv6(source_mac: Mac, header: &ipv6::Header, message: &[u8]) {
    if message.len() < icmpv6::HEADER_LEN {
        ICMPV6_INVALID.fetch_add(1, Ordering::Relaxed);
        return;
    }
    match message[0] {
        icmpv6::ECHO_REQUEST => {
            if !ipv6_destination_is_ours(header.destination) {
                return;
            }
            if icmpv6::parse_echo(header.source, header.destination, message).is_err() {
                ICMPV6_INVALID.fetch_add(1, Ordering::Relaxed);
                return;
            }
            ICMPV6_REQUESTS.fetch_add(1, Ordering::Relaxed);
            let mut reply = Packet::new();
            let built = ethernet::write(
                &mut reply,
                source_mac,
                our_mac(),
                ethernet::ETHERTYPE_IPV6,
            ) && ipv6::write(
                &mut reply,
                header.destination,
                header.source,
                ipv6::NEXT_HEADER_ICMPV6,
                ipv6::HOP_LIMIT,
                message.len(),
            ) && icmpv6::write_echo_reply(
                &mut reply,
                header.destination,
                header.source,
                message,
            ) && reply.pad_to_min();
            if built && send(reply.as_slice()) {
                ICMPV6_SENT.fetch_add(1, Ordering::Relaxed);
            }
        }
        icmpv6::ECHO_REPLY => {
            let echo = match icmpv6::parse_echo(header.source, header.destination, message) {
                Ok(echo) => echo,
                Err(_) => {
                    ICMPV6_INVALID.fetch_add(1, Ordering::Relaxed);
                    return;
                }
            };
            ICMPV6_REPLIES.fetch_add(1, Ordering::Relaxed);
            if echo.identifier != PING_IDENTIFIER {
                return;
            }
            if PING6_SEQUENCE.load(Ordering::SeqCst) == echo.sequence as u32 {
                PING6_SEEN.fetch_add(1, Ordering::SeqCst);
            }
        }
        ndp::TYPE_NS => {
            if header.hop_limit != ipv6::ND_HOP_LIMIT {
                return;
            }
            let ns = match ndp::parse_ns(header.source, header.destination, message) {
                Ok(ns) => ns,
                Err(_) => {
                    ICMPV6_INVALID.fetch_add(1, Ordering::Relaxed);
                    return;
                }
            };
            handle_neighbor_solicitation(source_mac, header, &ns);
        }
        ndp::TYPE_NA => {
            if header.hop_limit != ipv6::ND_HOP_LIMIT {
                return;
            }
            let na = match ndp::parse_na(header.source, header.destination, message) {
                Ok(na) => na,
                Err(_) => {
                    ICMPV6_INVALID.fetch_add(1, Ordering::Relaxed);
                    return;
                }
            };
            handle_neighbor_advertisement(source_mac, header, &na);
        }
        ndp::TYPE_RS => {
            if header.hop_limit != ipv6::ND_HOP_LIMIT {
                return;
            }
            let _ = ndp::parse_rs(header.source, header.destination, message);
        }
        ndp::TYPE_RA => {
            if header.hop_limit != ipv6::ND_HOP_LIMIT || !ipv6::is_link_local(&header.source)
            {
                return;
            }
            let ra = match ndp::parse_ra(header.source, header.destination, message) {
                Ok(ra) => ra,
                Err(_) => {
                    ICMPV6_INVALID.fetch_add(1, Ordering::Relaxed);
                    return;
                }
            };
            handle_router_advertisement(source_mac, header.source, &ra);
        }
        _ => {}
    }
}

fn handle_neighbor_solicitation(
    source_mac: Mac,
    header: &ipv6::Header,
    ns: &ndp::NeighborSolicitation,
) {
    if !ipv6::is_unspecified(&header.source) {
        let mac = ns.source_link_layer.unwrap_or(source_mac);
        NEIGHBORS.lock().insert(header.source, mac, now_ms());
    }
    let config = *CONFIG.lock();
    let mut duplicate = false;
    let mut respond = false;
    let mut our_mac = [0u8; 6];
    {
        let mut state = IPV6_STATE.lock();
        let global = config.ipv6.or(state.ra_global);
        if ns.target == state.link_local {
            match state.dad {
                DadState::Tentative => {
                    state.dad = DadState::Duplicate;
                    ND_DAD_CONFLICTS.fetch_add(1, Ordering::Relaxed);
                    duplicate = true;
                }
                DadState::Ready => {
                    respond = true;
                    our_mac = state.mac;
                }
                _ => {}
            }
        } else if Some(ns.target) == global && state.dad == DadState::Ready {
            respond = true;
            our_mac = state.mac;
        }
    }
    if duplicate || !respond {
        return;
    }
    let (destination, destination_mac, solicited) = if ipv6::is_unspecified(&header.source) {
        (
            ipv6::ALL_NODES,
            ipv6::multicast_ethernet(&ipv6::ALL_NODES),
            false,
        )
    } else {
        let mac = NEIGHBORS
            .lock()
            .lookup(header.source, now_ms())
            .unwrap_or(source_mac);
        (header.source, mac, true)
    };
    let mut reply = Packet::new();
    if ndp::write_neighbor_advertisement(
        &mut reply,
        destination_mac,
        ns.target,
        destination,
        ns.target,
        our_mac,
        solicited,
        true,
    ) && send(reply.as_slice())
    {
        ND_NA_SENT.fetch_add(1, Ordering::Relaxed);
    }
}

fn handle_neighbor_advertisement(
    source_mac: Mac,
    header: &ipv6::Header,
    na: &ndp::NeighborAdvertisement,
) {
    ND_NA_RECEIVED.fetch_add(1, Ordering::Relaxed);
    if ipv6::is_unspecified(&header.source) {
        return;
    }
    let mac = na.target_link_layer.unwrap_or(source_mac);
    NEIGHBORS.lock().insert(na.target, mac, now_ms());
    let mut state = IPV6_STATE.lock();
    if na.target == state.link_local && state.dad == DadState::Tentative {
        state.dad = DadState::Duplicate;
        ND_DAD_CONFLICTS.fetch_add(1, Ordering::Relaxed);
    }
}

fn handle_router_advertisement(
    source_mac: Mac,
    source: Ipv6,
    ra: &ndp::RouterAdvertisement,
) {
    ND_RA_RECEIVED.fetch_add(1, Ordering::Relaxed);
    let mac = ra.source_link_layer.unwrap_or(source_mac);
    NEIGHBORS.lock().insert(source, mac, now_ms());
    let config = *CONFIG.lock();
    let mut state = IPV6_STATE.lock();
    state.ra_received = true;
    if ra.router_lifetime > 0 && config.ipv6_gateway.is_none() {
        state.ra_router = Some(source);
        state.ra_lifetime = ra.router_lifetime;
    }
    if config.ipv6.is_none() {
        if let Some(prefix) = ra.prefix {
            if prefix.autonomous && prefix.valid_lifetime > 0 && prefix.prefix_len == 64 {
                if let Some(address) =
                    ipv6::from_prefix_eui64(prefix.prefix, prefix.prefix_len, state.mac)
                {
                    if ipv6::is_unicast_global(&address) {
                        state.ra_global = Some(address);
                        state.ra_prefix = Some((prefix.prefix, prefix.prefix_len));
                    }
                }
            }
        }
    }
}

fn transmit_udp_v6(
    target_mac: Mac,
    source: Ipv6,
    destination: Ipv6,
    source_port: u16,
    destination_port: u16,
    payload: &[u8],
) -> bool {
    let mut frame = Packet::new();
    let built = ethernet::write(
        &mut frame,
        target_mac,
        our_mac(),
        ethernet::ETHERTYPE_IPV6,
    ) && ipv6::write(
        &mut frame,
        source,
        destination,
        ipv6::NEXT_HEADER_UDP,
        ipv6::HOP_LIMIT,
        udp::HEADER_LEN + payload.len(),
    ) && udp::write_v6(
        &mut frame,
        source,
        destination,
        source_port,
        destination_port,
        payload,
    ) && frame.pad_to_min();
    if !built {
        return false;
    }
    UDP6_SENT.fetch_add(1, Ordering::Relaxed);
    send(frame.as_slice())
}

fn handle_udp_v6(header: &ipv6::Header, payload: &[u8]) {
    match udp::parse_v6(payload, header.source, header.destination) {
        Ok(_) => {
            UDP6_RECEIVED.fetch_add(1, Ordering::Relaxed);
        }
        Err(_) => {
            UDP_INVALID.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Send one UDP datagram over IPv6 without waiting for neighbor resolution.
pub fn udp_try_send_v6(
    destination: Ipv6,
    destination_port: u16,
    source_port: u16,
    payload: &[u8],
) -> UdpSend {
    if !ready() {
        return UdpSend::Failed;
    }
    let Some(source) = ipv6_source_for(destination) else {
        return UdpSend::Failed;
    };
    if ipv6::is_multicast(&destination) {
        let mac = ipv6::multicast_ethernet(&destination);
        return if transmit_udp_v6(
            mac,
            source,
            destination,
            source_port,
            destination_port,
            payload,
        ) {
            UdpSend::Sent
        } else {
            UdpSend::Failed
        };
    }
    let Some(next_hop) = ipv6_next_hop(destination) else {
        return UdpSend::Failed;
    };
    let now = now_ms();
    if let Some(mac) = NEIGHBORS.lock().lookup(next_hop, now) {
        return if transmit_udp_v6(
            mac,
            source,
            destination,
            source_port,
            destination_port,
            payload,
        ) {
            UdpSend::Sent
        } else {
            UdpSend::Failed
        };
    }
    if request_neighbor(next_hop, source) {
        UdpSend::Pending
    } else {
        UdpSend::Failed
    }
}

/// Send one UDP datagram over IPv6, resolving the next hop with neighbor
/// discovery when it is not cached yet.
pub fn udp_send_v6(
    destination: Ipv6,
    destination_port: u16,
    source_port: u16,
    payload: &[u8],
) -> bool {
    if !ready() {
        return false;
    }
    let Some(source) = ipv6_source_for(destination) else {
        return false;
    };
    let target_mac = if ipv6::is_multicast(&destination) {
        ipv6::multicast_ethernet(&destination)
    } else {
        let Some(next_hop) = ipv6_next_hop(destination) else {
            return false;
        };
        match resolve6(next_hop, UDP_ARP_TIMEOUT_MS) {
            Some(mac) => mac,
            None => return false,
        }
    };
    transmit_udp_v6(
        target_mac,
        source,
        destination,
        source_port,
        destination_port,
        payload,
    )
}

fn request_neighbor(target: Ipv6, source: Ipv6) -> bool {
    if !ipv6::is_unicast_global(&target) && !ipv6::is_link_local(&target) {
        return false;
    }
    let now = now_ms();
    {
        let mut last = ND_LAST_REQUEST.lock();
        if last.0 == target && last.1 != u64::MAX && now.saturating_sub(last.1) < ND_RETRY_MS
        {
            return true;
        }
        *last = (target, now);
    }
    if !ipv6_dad_ready() {
        return false;
    }
    let mut request = Packet::new();
    if !ndp::write_neighbor_solicitation(&mut request, our_mac(), source, target, true) {
        return false;
    }
    if !send(request.as_slice()) {
        return false;
    }
    ND_NS_SENT.fetch_add(1, Ordering::Relaxed);
    true
}

/// Resolve `target` to a MAC with Neighbor Solicitation and Advertisement.
pub fn resolve6(target: Ipv6, timeout_ms: u64) -> Option<Mac> {
    if ipv6::is_multicast(&target) {
        return Some(ipv6::multicast_ethernet(&target));
    }
    let deadline = now_ms().saturating_add(timeout_ms);
    let link_local = ensure_ipv6_link_local(timeout_ms)?;
    if let Some(mac) = NEIGHBORS.lock().lookup(target, now_ms()) {
        return Some(mac);
    }
    if !ready() {
        return None;
    }
    if !request_neighbor(target, link_local) {
        return None;
    }
    let mut last_send = now_ms();
    loop {
        let _ = poll();
        let now = now_ms();
        if let Some(mac) = NEIGHBORS.lock().lookup(target, now) {
            return Some(mac);
        }
        if now >= deadline {
            return None;
        }
        if now.saturating_sub(last_send) >= ND_RETRY_MS {
            if !request_neighbor(target, link_local) {
                return None;
            }
            last_send = now;
        }
        core::hint::spin_loop();
    }
}

/// Send one already-built TCP segment over IPv6. A missing neighbor entry sends
/// a Neighbor Solicitation and returns false so the caller can retry.
pub(crate) fn tcp_send_frame_v6(local_ip: Ipv6, remote_ip: Ipv6, segment: &[u8]) -> bool {
    if !ready() {
        return false;
    }
    let source_ip = if ipv6::is_unspecified(&local_ip) {
        match ipv6_source_for(remote_ip) {
            Some(ip) => ip,
            None => return false,
        }
    } else {
        local_ip
    };
    let target_ip = match ipv6_next_hop(remote_ip) {
        Some(ip) => ip,
        None => return false,
    };
    let now = now_ms();
    let target_mac = match NEIGHBORS.lock().lookup(target_ip, now) {
        Some(mac) => mac,
        None => {
            if let Some(link_local) = ipv6_link_local() {
                let _ = request_neighbor(target_ip, link_local);
            }
            return false;
        }
    };
    let mut frame = Packet::new();
    let built = ethernet::write(
        &mut frame,
        target_mac,
        our_mac(),
        ethernet::ETHERTYPE_IPV6,
    ) && ipv6::write(
        &mut frame,
        source_ip,
        remote_ip,
        ipv6::NEXT_HEADER_TCP,
        ipv6::HOP_LIMIT,
        segment.len(),
    ) && frame.push(segment)
        && frame.pad_to_min();
    if !built {
        return false;
    }
    send(frame.as_slice())
}

#[derive(Clone, Copy)]
pub struct Ping6Report {
    pub target: Ipv6,
    pub source: Option<Ipv6>,
    pub resolved: Option<Mac>,
    pub sent: usize,
    pub replies: usize,
    pub timeouts: usize,
    pub rtt_us: u64,
}

/// Send `count` ICMPv6 echo requests and wait for the matching replies. Every
/// wait is bounded by `timeout_ms`.
pub fn ping6(target: Ipv6, count: usize, timeout_ms: u64) -> Ping6Report {
    let mut report = Ping6Report {
        target,
        source: None,
        resolved: None,
        sent: 0,
        replies: 0,
        timeouts: 0,
        rtt_us: u64::MAX,
    };
    if ipv6::is_unspecified(&target) {
        return report;
    }
    let Some(link_local) = ensure_ipv6_link_local(timeout_ms) else {
        return report;
    };
    let destination_mac = if ipv6::is_multicast(&target) {
        ipv6::multicast_ethernet(&target)
    } else {
        let Some(next_hop) = ipv6_next_hop(target) else {
            return report;
        };
        match resolve6(next_hop, timeout_ms) {
            Some(mac) => mac,
            None => return report,
        }
    };
    let source = if ipv6::is_multicast(&target) || ipv6::is_link_local(&target) {
        link_local
    } else {
        match ipv6_global() {
            Some(global) => global,
            None => return report,
        }
    };
    report.source = Some(source);
    report.resolved = Some(destination_mac);
    for sequence in 1..=count as u16 {
        PING6_SEEN.store(0, Ordering::SeqCst);
        PING6_SEQUENCE.store(sequence as u32, Ordering::SeqCst);
        let mut frame = Packet::new();
        let built = ethernet::write(
            &mut frame,
            destination_mac,
            our_mac(),
            ethernet::ETHERTYPE_IPV6,
        ) && ipv6::write(
            &mut frame,
            source,
            target,
            ipv6::NEXT_HEADER_ICMPV6,
            ipv6::HOP_LIMIT,
            icmpv6::HEADER_LEN + PING_PAYLOAD.len(),
        ) && icmpv6::write_echo_request(
            &mut frame,
            source,
            target,
            PING_IDENTIFIER,
            sequence,
            PING_PAYLOAD,
        ) && frame.pad_to_min();
        if !built || !send(frame.as_slice()) {
            PING6_SEQUENCE.store(0, Ordering::SeqCst);
            report.timeouts += 1;
            continue;
        }
        report.sent += 1;
        ICMPV6_SENT.fetch_add(1, Ordering::Relaxed);
        let start = now_us();
        let deadline = now_ms().saturating_add(timeout_ms);
        while now_ms() < deadline {
            let _ = poll();
            if PING6_SEEN.load(Ordering::SeqCst) > 0 {
                break;
            }
            core::hint::spin_loop();
        }
        let elapsed = now_us().saturating_sub(start);
        if PING6_SEEN.load(Ordering::SeqCst) > 0 {
            report.replies += 1;
            if elapsed < report.rtt_us {
                report.rtt_us = elapsed;
            }
        } else {
            report.timeouts += 1;
        }
        PING6_SEQUENCE.store(0, Ordering::SeqCst);
    }
    report
}

pub const BOOT_RA_TIMEOUT_MS: u64 = 1500;
pub const BOOT_PING6_COUNT: usize = 3;
pub const BOOT_PING6_TIMEOUT_MS: u64 = 500;

#[derive(Clone, Copy)]
pub struct LiveReport6 {
    pub link_local: Ipv6,
    pub dad_passed: bool,
    pub global: Option<Ipv6>,
    pub global_prefix_len: u8,
    pub global_source: &'static str,
    pub router: Option<Ipv6>,
    pub router_source: &'static str,
    pub target: Option<Ipv6>,
    pub resolved: bool,
    pub neighbor_mac: Option<Mac>,
    pub ns_sent: u64,
    pub na_received: u64,
    pub sent: usize,
    pub replies: usize,
    pub timeouts: usize,
    pub rtt_us: u64,
    pub waited_ms: u64,
}

/// Bounded IPv6 boot probe: finish DAD, wait for a router advertisement when no
/// static global address is configured, then resolve and ping one host-side
/// address three times. A silent link costs at most DAD + RA + ping budgets and
/// never touches the public internet.
pub fn boot_probe6() -> LiveReport6 {
    let started = now_ms();
    let mut report = LiveReport6 {
        link_local: ipv6_link_local_configured().unwrap_or(ipv6::UNSPECIFIED),
        dad_passed: false,
        global: None,
        global_prefix_len: 64,
        global_source: "none",
        router: None,
        router_source: "none",
        target: None,
        resolved: false,
        neighbor_mac: None,
        ns_sent: 0,
        na_received: 0,
        sent: 0,
        replies: 0,
        timeouts: 0,
        rtt_us: u64::MAX,
        waited_ms: 0,
    };
    if !ready() {
        return report;
    }
    let link_local = match ensure_ipv6_link_local(DAD_WAIT_MS + 200) {
        Some(address) => address,
        None => {
            report.link_local =
                ipv6_link_local_configured().unwrap_or(ipv6::UNSPECIFIED);
            report.waited_ms = now_ms().saturating_sub(started);
            return report;
        }
    };
    report.link_local = link_local;
    report.dad_passed = true;
    let config = *CONFIG.lock();
    if config.ipv6.is_none() || config.ipv6_gateway.is_none() {
        let deadline = now_ms().saturating_add(BOOT_RA_TIMEOUT_MS);
        loop {
            let received = IPV6_STATE.lock().ra_received;
            if received || now_ms() >= deadline {
                break;
            }
            let _ = poll();
            core::hint::spin_loop();
        }
    }
    report.global = ipv6_global();
    report.global_source = ipv6_global_source();
    if let Some((_, prefix_len)) = ipv6_global_prefix() {
        report.global_prefix_len = prefix_len;
    }
    report.router = ipv6_router();
    report.router_source = ipv6_router_source();
    let mut target = report.router;
    if report.router_source == "router advertisement" {
        if let (Some(router), Some(global), Some((anchor, 64))) =
            (report.router, report.global, ipv6_global_prefix())
        {
            if ipv6::is_link_local(&router) {
                let mut candidate = anchor;
                candidate[8..16].copy_from_slice(&router[8..16]);
                if candidate != global && ipv6::is_unicast_global(&candidate) {
                    target = Some(candidate);
                }
            }
        }
    }
    if let Some(target) = target {
        report.target = Some(target);
        let ns_before = ND_NS_SENT.load(Ordering::Relaxed);
        let na_before = ND_NA_RECEIVED.load(Ordering::Relaxed);
        let ping = ping6(target, BOOT_PING6_COUNT, BOOT_PING6_TIMEOUT_MS);
        report.resolved = ping.resolved.is_some();
        report.neighbor_mac = ping.resolved;
        report.ns_sent = ND_NS_SENT.load(Ordering::Relaxed).saturating_sub(ns_before);
        report.na_received = ND_NA_RECEIVED.load(Ordering::Relaxed).saturating_sub(na_before);
        report.sent = ping.sent;
        report.replies = ping.replies;
        report.timeouts = ping.timeouts;
        report.rtt_us = ping.rtt_us;
    }
    report.waited_ms = now_ms().saturating_sub(started);
    report
}

fn report_boot_probe6() {
    let probe6 = boot_probe6();
    crate::kprintln!(
        "[net6] dad        {}/64 | {}",
        ipv6_text(probe6.link_local),
        if probe6.dad_passed {
            "passed"
        } else {
            "failed"
        }
    );
    match probe6.global {
        Some(address) => crate::kprintln!(
            "[net6] global     {}/{} | {}",
            ipv6_text(address),
            probe6.global_prefix_len,
            probe6.global_source
        ),
        None => crate::kprintln!("[net6] global     none | none"),
    }
    match probe6.router {
        Some(router) => crate::kprintln!(
            "[net6] router     {} | {}",
            ipv6_text(router),
            probe6.router_source
        ),
        None => crate::kprintln!("[net6] router     none | none"),
    }
    match (probe6.target, probe6.neighbor_mac) {
        (Some(target), Some(mac)) => crate::kprintln!(
            "[net6] ndp        {} -> {} | resolved | ns {} na {}",
            ipv6_text(target),
            mac_text(mac),
            probe6.ns_sent,
            probe6.na_received
        ),
        (Some(target), None) => crate::kprintln!(
            "[net6] ndp        {} | unresolved | ns {} na {}",
            ipv6_text(target),
            probe6.ns_sent,
            probe6.na_received
        ),
        (None, _) => crate::kprintln!("[net6] ndp        none"),
    }
    match probe6.target {
        Some(target) if probe6.sent > 0 => crate::kprintln!(
            "[net6] ping6      {} | {}/{} replies | rtt {} us | {} timeouts | {} ms",
            ipv6_text(target),
            probe6.replies,
            probe6.sent,
            if probe6.rtt_us == u64::MAX {
                0
            } else {
                probe6.rtt_us
            },
            probe6.timeouts,
            probe6.waited_ms
        ),
        Some(target) => crate::kprintln!(
            "[net6] ping6      {} | 0/0 replies | {} ms",
            ipv6_text(target),
            probe6.waited_ms
        ),
        None => crate::kprintln!("[net6] ping6      none | {} ms", probe6.waited_ms),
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

pub fn ipv6_text(ip: Ipv6) -> alloc::string::String {
    ipv6::format(ip)
}

pub fn parse_ip6(text: &str) -> Option<Ipv6> {
    ipv6::parse_text(text)
}
