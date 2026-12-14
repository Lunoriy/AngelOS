//! ANGEL NET DNS — a name to an address over UDP port 53.
//!
//! The wire format lives in the `angeldns` crate so it can be tested on the
//! host against captured packets. This file is the part that cannot leave ring
//! 0: it sends the query, waits for the answer, matches it to the question and
//! fills the cache.
//!
//! Boundaries:
//! - One query is in flight at a time. `PENDING` holds the identification and
//!   the question; a datagram whose identification does not match is ignored,
//!   and so is one that arrived after the slot was cleared.
//! - Every wait is bounded. A query gets [`QUERY_TIMEOUT_MS`] and there are
//!   [`ATTEMPTS`] attempts, so a silent server costs at most two short waits and
//!   the caller gets `timeout`. Nothing here waits forever and nothing retries
//!   in the background.
//! - The cache is checked before the network, so a repeated name costs no
//!   packet. Only A records are cached; an AAAA answer is parsed and returned but
//!   not stored, because `resolve4` is the only caller today.
//!
//! The server address comes from `/etc/network.conf` (`dns=`) and falls back to
//! [`crate::net::config::DEFAULT_DNS`], the QEMU user-mode resolver. There is no
//! DHCP in this tree, so nothing else can supply one yet.

use core::sync::atomic::{AtomicU32, Ordering};

use angeldns::{self, DnsError, Name, TYPE_A};

use super::ipv4::Ipv4;
use super::{configuration, now_ms, poll, ready, udp_send};
use crate::sync::SpinLock;

/// The server listens here.
pub const SERVER_PORT: u16 = 53;
/// Our own source port. One query in flight, so one fixed port is enough.
pub const LOCAL_PORT: u16 = 0xC35F;
/// How long one attempt waits for an answer.
pub const QUERY_TIMEOUT_MS: u64 = 400;
/// Attempts per name: the first try and one retry.
pub const ATTEMPTS: usize = 2;
/// Largest query we build; a name never needs more than this.
const QUERY_LIMIT: usize = 512;

struct Pending {
    id: u16,
    name: Name,
    done: Option<Result<angeldns::Answer, DnsError>>,
    malformed: bool,
}

static PENDING: SpinLock<Option<Pending>> = SpinLock::new(None);
static CACHE: SpinLock<angeldns::Cache> = SpinLock::new(angeldns::Cache::new());
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// Identification for one transaction. Two sources are mixed so a reply cannot
/// be predicted from the previous one: a counter and the clock.
fn next_id() -> u16 {
    let counter = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let stamp = (now_ms() as u32) ^ counter.wrapping_mul(0x9E37_79B9);
    (stamp ^ (stamp >> 16)) as u16
}

#[derive(Clone, Copy)]
pub struct CacheStatus {
    pub entries: usize,
    pub capacity: usize,
    pub hits: u64,
    pub misses: u64,
    pub inserts: u64,
    pub evictions: u64,
}

/// Occupancy and counters for a status line. A shell command can print this
/// without touching the network.
pub fn cache_status() -> CacheStatus {
    let stats = CACHE.lock().stats(now_ms());
    CacheStatus {
        entries: stats.entries,
        capacity: stats.capacity,
        hits: stats.hits,
        misses: stats.misses,
        inserts: stats.inserts,
        evictions: stats.evictions,
    }
}

pub fn clear_cache() {
    CACHE.lock().clear();
}

/// Resolve `name` to an IPv4 address.
///
/// Order: cache, then the configured server. Errors: `timeout` when no answer
/// arrived inside the deadline, `server failure` for SERVFAIL/NOTIMP/REFUSED,
/// `name not found` for NXDOMAIN, `malformed answer` for a packet that does not
/// decode, `invalid name` for a name we refuse to send, `network unavailable`
/// when there is no adapter, no server address or no ARP answer for the server.
pub fn resolve4(name: &str) -> Result<[u8; 4], DnsError> {
    if let Some(address) = CACHE.lock().lookup(name, TYPE_A, now_ms()) {
        return Ok(address);
    }
    let answer = query(name, TYPE_A)?;
    let address = answer.address.ok_or(DnsError::Malformed)?;
    CACHE
        .lock()
        .insert(name, TYPE_A, address, answer.ttl, now_ms());
    Ok(address)
}

/// One transaction: build, send, wait, match. The caller owns the cache.
pub fn query(name: &str, qtype: u16) -> Result<angeldns::Answer, DnsError> {
    if !ready() {
        return Err(DnsError::Unavailable);
    }
    let server: Ipv4 = configuration().dns;
    if server == [0, 0, 0, 0] {
        return Err(DnsError::Unavailable);
    }
    let question = Name::parse(name)?;
    let id = next_id();
    let mut query_bytes = [0u8; QUERY_LIMIT];
    let length = angeldns::build_query(name, qtype, id, &mut query_bytes)?;
    *PENDING.lock() = Some(Pending {
        id,
        name: question,
        done: None,
        malformed: false,
    });

    let mut malformed = false;
    let mut sent = false;
    for _ in 0..ATTEMPTS {
        if !udp_send(server, SERVER_PORT, LOCAL_PORT, &query_bytes[..length]) {
            if !sent {
                *PENDING.lock() = None;
                return Err(DnsError::Unavailable);
            }
            // The retry could not be sent; the first attempt may still have
            // been answered, so the result slot is checked once more below.
            break;
        }
        sent = true;
        let deadline = now_ms().saturating_add(QUERY_TIMEOUT_MS);
        loop {
            let _ = poll();
            let done = {
                let pending = PENDING.lock();
                match pending.as_ref() {
                    Some(slot) => slot.done,
                    None => None,
                }
            };
            if let Some(result) = done {
                *PENDING.lock() = None;
                return result;
            }
            if now_ms() >= deadline {
                break;
            }
            core::hint::spin_loop();
        }
        {
            let pending = PENDING.lock();
            if let Some(slot) = pending.as_ref() {
                malformed = slot.malformed;
            }
        }
    }
    *PENDING.lock() = None;
    // A packet that matched the identification but did not decode is a
    // different failure from silence, and the caller should see it.
    Err(if malformed {
        DnsError::Malformed
    } else {
        DnsError::Timeout
    })
}

/// Hand one received datagram to the resolver.
///
/// Returns `true` when it belonged to the query in flight. Everything else —
/// another port, another identification, no query — is dropped without a
/// counter of its own, because an unsolicited datagram is not an error.
pub fn receive(_source: Ipv4, destination_port: u16, payload: &[u8]) -> bool {
    if destination_port != LOCAL_PORT {
        return false;
    }
    let Some(id) = angeldns::query_id(payload) else {
        return false;
    };
    let mut pending = PENDING.lock();
    let Some(slot) = pending.as_mut() else {
        return false;
    };
    if slot.done.is_some() || id != slot.id {
        return false;
    }
    match angeldns::parse_answer(payload, slot.id, TYPE_A) {
        Ok(answer) => {
            if answer.question != slot.name {
                slot.malformed = true;
                return false;
            }
            slot.done = Some(Ok(answer));
            true
        }
        Err(error @ (DnsError::NameNotFound | DnsError::ServerFailure)) => {
            slot.done = Some(Err(error));
            true
        }
        Err(_) => {
            slot.malformed = true;
            false
        }
    }
}
