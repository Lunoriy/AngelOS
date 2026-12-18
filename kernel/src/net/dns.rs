//! ANGEL NET DNS — a name to an address over UDP port 53.
//!
//! The wire format, parser, TTL cache and query state machine live in the
//! `angeldns` crate so they run in host tests against captured packets. This
//! file owns the network side: it starts a query, hands the datagram to the
//! non-blocking UDP path, feeds received datagrams into the state machine and
//! stores completed answers.
//!
//! The state machine moves through `Idle -> Sending -> Waiting -> Done | Error`
//! and is driven by [`tick`], which [`super::tick`] calls after draining the
//! receive ring. One query is in flight at a time. A silent server gets two
//! retries with the timeouts in [`RETRY_TIMEOUTS_MS`] (1 s and 3 s), so a query
//! finishes in at most [`TOTAL_TIMEOUT_MS`] (5 s). Nothing in the wait loop
//! sleeps forever and every length is checked by the codec before it is read.
//!
//! The server address is `Config.dns`: a DHCP lease fills it when option 6 is
//! present, otherwise it stays the configured (`/etc/network.conf`, `dns=`) or
//! default [`super::config::DEFAULT_DNS`] value. `0.0.0.0` disables DNS.

use core::sync::atomic::{AtomicU32, Ordering};

use angeldns::{self, CacheEntry, Name, Query, QueryTick, TYPE_A, TYPE_AAAA};
pub use angeldns::{DnsError, ResolverState as State, MAX_CACHE_ENTRIES};

use super::ipv4::Ipv4;
use super::ipv6::{self, Address};
use super::{configuration, now_ms, ready, udp_try_send, UdpSend};
use crate::sync::SpinLock;

/// The server listens here.
pub const SERVER_PORT: u16 = 53;
/// Our own source port. One query in flight, so one fixed port is enough.
pub const LOCAL_PORT: u16 = 0xC35F;
/// First-attempt wait.
pub const QUERY_TIMEOUT_MS: u64 = angeldns::QUERY_TIMEOUT_MS;
/// Two retry waits: 1 s, then 3 s.
pub const RETRY_TIMEOUTS_MS: [u64; 2] = angeldns::RETRY_TIMEOUTS_MS;
/// First try plus two retries.
pub const ATTEMPTS: usize = angeldns::ATTEMPTS;
/// Worst-case wall time for one name.
pub const TOTAL_TIMEOUT_MS: u64 = angeldns::TOTAL_TIMEOUT_MS;

static QUERY: SpinLock<Option<Query>> = SpinLock::new(None);
static CACHE: SpinLock<angeldns::Cache> = SpinLock::new(angeldns::Cache::new());
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// Identification for one transaction. Two sources are mixed so a reply cannot
/// be predicted from the previous one: a counter and the clock.
fn next_id() -> u16 {
    let counter = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let stamp = (now_ms() as u32) ^ counter.wrapping_mul(0x9E37_79B9);
    (stamp ^ (stamp >> 16)) as u16
}

/// The resolver address currently in use. DHCP writes this field on a lease;
/// a static or default configuration fills it otherwise.
pub fn server() -> Ipv4 {
    configuration().dns
}

/// State of the query slot: `Idle` when nothing is in flight.
pub fn state() -> State {
    QUERY
        .lock()
        .as_ref()
        .map(|query| query.state())
        .unwrap_or(State::Idle)
}

#[derive(Clone, Copy)]
pub struct CacheStatus {
    pub entries: usize,
    pub capacity: usize,
    pub hits: u64,
    pub misses: u64,
    pub inserts: u64,
    pub evictions: u64,
    pub expired: u64,
    pub zero_ttl: u64,
}

/// Occupancy and counters for a status line.
pub fn cache_status() -> CacheStatus {
    let stats = CACHE.lock().stats(now_ms());
    CacheStatus {
        entries: stats.entries,
        capacity: stats.capacity,
        hits: stats.hits,
        misses: stats.misses,
        inserts: stats.inserts,
        evictions: stats.evictions,
        expired: stats.expired,
        zero_ttl: stats.zero_ttl,
    }
}

/// Live cache entries with their remaining TTL, for `dns cache`.
pub fn cache_entries() -> [Option<CacheEntry>; MAX_CACHE_ENTRIES] {
    let now = now_ms();
    let cache = CACHE.lock();
    let mut rows = [None; MAX_CACHE_ENTRIES];
    for (index, row) in rows.iter_mut().enumerate() {
        *row = cache.at(index, now);
    }
    rows
}

pub fn clear_cache() {
    CACHE.lock().clear();
}

/// Presentation form of a decoded name, for the shell.
pub fn name_text(name: &Name) -> alloc::string::String {
    let mut buffer = [0u8; angeldns::MAX_NAME + 1];
    match name.write_text(&mut buffer) {
        Some(length) => {
            alloc::string::String::from(core::str::from_utf8(&buffer[..length]).unwrap_or("?"))
        }
        None => alloc::string::String::from("?"),
    }
}

/// Start one non-blocking query. The network tick sends it and advances the
/// retries; [`take_result`] returns the answer once the state is `Done` or
/// `Error`.
pub fn start(name: &str, qtype: u16) -> Result<(), DnsError> {
    if !ready() {
        return Err(DnsError::Unavailable);
    }
    if server() == [0, 0, 0, 0] {
        return Err(DnsError::Unavailable);
    }
    let id = next_id();
    let mut query = Query::new();
    query.start(name, qtype, id, now_ms())?;
    *QUERY.lock() = Some(query);
    Ok(())
}

/// Drive the active query from the network tick. In `Sending` this tries a
/// non-blocking UDP transmit; if the ARP entry is not ready yet it sends a
/// request and leaves the state in `Sending`, so the next tick can try again.
pub fn tick(now_ms: u64) {
    let action = {
        let mut slot = QUERY.lock();
        match slot.as_mut() {
            Some(query) => query.tick(now_ms),
            None => return,
        }
    };
    if action != QueryTick::Send {
        return;
    }
    let payload = {
        let slot = QUERY.lock();
        let Some(query) = slot.as_ref() else {
            return;
        };
        let bytes = query.query_bytes();
        let mut packet = [0u8; angeldns::QUERY_MAX];
        if bytes.len() > packet.len() {
            None
        } else {
            packet[..bytes.len()].copy_from_slice(bytes);
            Some((server(), packet, bytes.len()))
        }
    };
    let Some((server, packet, length)) = payload else {
        if let Some(query) = QUERY.lock().as_mut() {
            query.on_sent(false, now_ms);
        }
        return;
    };
    if server == [0, 0, 0, 0] {
        if let Some(query) = QUERY.lock().as_mut() {
            query.on_sent(false, now_ms);
        }
        return;
    }
    match udp_try_send(server, SERVER_PORT, LOCAL_PORT, &packet[..length]) {
        UdpSend::Pending => {}
        UdpSend::Sent => {
            if let Some(query) = QUERY.lock().as_mut() {
                query.on_sent(true, now_ms);
            }
        }
        UdpSend::Failed => {
            if let Some(query) = QUERY.lock().as_mut() {
                query.on_sent(false, now_ms);
            }
        }
    }
}

/// Hand one received datagram to the active query.
pub fn receive(_source: Ipv4, destination_port: u16, payload: &[u8]) -> bool {
    if destination_port != LOCAL_PORT {
        return false;
    }
    let mut slot = QUERY.lock();
    let Some(query) = slot.as_mut() else {
        return false;
    };
    query.on_packet(payload)
}

/// Take the result of a finished query and clear the slot. An A answer is
/// stored in the cache with the TTL the answer carried.
pub fn take_result() -> Option<Result<angeldns::Answer, DnsError>> {
    let (question, qtype, result) = {
        let mut slot = QUERY.lock();
        let Some(query) = slot.as_ref() else {
            return None;
        };
        if query.state() != State::Done && query.state() != State::Error {
            return None;
        }
        let values = (
            query.question(),
            query.qtype(),
            query.result().unwrap_or(Err(DnsError::Malformed)),
        );
        *slot = None;
        values
    };
    match qtype {
        TYPE_A => {
            if let Ok(answer) = result {
                if let Some(address) = answer.address {
                    CACHE
                        .lock()
                        .insert_name(&question, TYPE_A, address, answer.ttl, now_ms());
                }
            }
        }
        TYPE_AAAA => {
            if let Ok(answer) = result {
                if let Some(address) = answer.address_v6 {
                    CACHE
                        .lock()
                        .insert_name_v6(&question, address, answer.ttl, now_ms());
                }
            }
        }
        _ => {}
    }
    Some(result)
}

fn wait_result() -> Result<angeldns::Answer, DnsError> {
    let started = now_ms();
    let hard_deadline = started.saturating_add(TOTAL_TIMEOUT_MS.saturating_add(100));
    loop {
        super::tick();
        match state() {
            State::Done | State::Error => {
                return take_result().unwrap_or(Err(DnsError::Malformed));
            }
            _ => {}
        }
        if now_ms() >= hard_deadline {
            *QUERY.lock() = None;
            return Err(DnsError::Timeout);
        }
        core::hint::spin_loop();
    }
}

/// Resolve `name` to an IPv4 address.
///
/// Order: cache, then the server from the active configuration. Errors:
/// `timeout` when no answer arrived before the last deadline, `server failure`
/// for SERVFAIL/NOTIMP/REFUSED, `name not found` for NXDOMAIN, `malformed
/// answer` for a packet that does not decode or a pointer loop, `invalid name`
/// for a name we refuse to send, `network unavailable` when there is no
/// adapter, no server address or the transmit failed.
pub fn resolve4(name: &str) -> Result<[u8; 4], DnsError> {
    if let Some(address) = CACHE.lock().lookup(name, TYPE_A, now_ms()) {
        return Ok(address);
    }
    let answer = query(name, TYPE_A)?;
    answer.address.ok_or(DnsError::Malformed)
}

/// Resolve `name` to an IPv6 address, using the cache first.
pub fn resolve6(name: &str) -> Result<[u8; 16], DnsError> {
    if let Some(address) = CACHE.lock().lookup_v6(name, now_ms()) {
        return Ok(address);
    }
    let answer = query(name, TYPE_AAAA)?;
    answer.address_v6.ok_or(DnsError::Malformed)
}

/// Both address families for one name, and the last error when a query failed.
#[derive(Clone, Copy)]
pub struct HostAnswers {
    pub v4: Option<[u8; 4]>,
    pub v6: Option<[u8; 16]>,
    pub error: Option<DnsError>,
}

/// Ask for A and AAAA next to each other. Each family uses the cache first;
/// a failing family does not stop the other query.
pub fn lookup_host(name: &str) -> HostAnswers {
    let mut error = None;
    let mut v4 = CACHE.lock().lookup(name, TYPE_A, now_ms());
    if v4.is_none() {
        match resolve4(name) {
            Ok(address) => v4 = Some(address),
            Err(failure) => error = Some(failure),
        }
    }
    let mut v6 = CACHE.lock().lookup_v6(name, now_ms());
    if v6.is_none() {
        match resolve6(name) {
            Ok(address) => v6 = Some(address),
            Err(failure) => {
                if error.is_none() {
                    error = Some(failure);
                }
            }
        }
    }
    HostAnswers { v4, v6, error }
}

/// Pick the address family to use: IPv6 when this host has a global IPv6
/// address and the name has an AAAA record, otherwise IPv4.
pub fn resolve_host(name: &str) -> Result<Address, DnsError> {
    let answers = lookup_host(name);
    ipv6::prefer_v6(super::has_global_ipv6(), answers.v4, answers.v6)
        .ok_or_else(|| answers.error.unwrap_or(DnsError::Malformed))
}

/// One transaction through the state machine. The caller owns caching.
pub fn query(name: &str, qtype: u16) -> Result<angeldns::Answer, DnsError> {
    start(name, qtype)?;
    wait_result()
}
