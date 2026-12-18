//! ANGELDNS — the DNS wire format and a bounded cache, without an allocator.
//!
//! The kernel resolves names over UDP, but the codec itself is plain Rust with
//! no kernel dependency: `kernel/src/net/dns.rs` owns the socket, the deadline
//! and the retry, this crate owns the bytes. That split is what makes host
//! tests on captured packets possible for code that usually only runs in ring 0.
//!
//! Scope: one question per query, A, AAAA and CNAME records in the answer
//! section, backwards compression pointers, and a 32-entry cache that expires
//! from the record TTL. No DNSSEC, no EDNS(0), no search list, no TCP fallback
//! for a truncated answer.

#![no_std]

/// Fixed header: identification, flags, four counts.
pub const HEADER_LEN: usize = 12;
/// Longest name in wire form, the root label included.
pub const MAX_NAME: usize = 255;
/// Longest single label.
pub const MAX_LABEL: usize = 63;
/// Entries the cache holds; the array is fixed and never grows.
pub const MAX_CACHE_ENTRIES: usize = 32;
/// CNAME hops one answer may take before it is refused.
pub const MAX_CNAME_HOPS: usize = 8;
/// Backwards pointers one name may follow before it is refused.
pub const MAX_POINTERS: usize = 32;

pub const TYPE_A: u16 = 1;
pub const TYPE_CNAME: u16 = 5;
pub const TYPE_AAAA: u16 = 28;
pub const CLASS_IN: u16 = 1;

pub const RCODE_NOERROR: u8 = 0;
pub const RCODE_FORMERR: u8 = 1;
pub const RCODE_SERVFAIL: u8 = 2;
pub const RCODE_NXDOMAIN: u8 = 3;
pub const RCODE_NOTIMP: u8 = 4;
pub const RCODE_REFUSED: u8 = 5;

const FLAG_QR: u8 = 0x80;
const FLAG_OPCODE: u8 = 0x78;
const FLAG_TC: u8 = 0x02;
/// Recursion desired, the only request flag this client sets.
pub const FLAG_RD: u8 = 0x01;

/// Why a name could not be turned into an address.
///
/// The four names the caller may see are `timeout`, `server failure`,
/// `name not found` and `malformed answer`; the rest describe a request that
/// never reached the network.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DnsError {
    Timeout,
    ServerFailure,
    NameNotFound,
    Malformed,
    InvalidName,
    NoSpace,
    Unavailable,
}

impl DnsError {
    pub fn as_str(self) -> &'static str {
        match self {
            DnsError::Timeout => "timeout",
            DnsError::ServerFailure => "server failure",
            DnsError::NameNotFound => "name not found",
            DnsError::Malformed => "malformed answer",
            DnsError::InvalidName => "invalid name",
            DnsError::NoSpace => "query buffer too small",
            DnsError::Unavailable => "network unavailable",
        }
    }
}

/// A domain name in wire form: length-prefixed labels, one zero byte last.
///
/// Names are stored uncompressed and lower case, so two names compare byte for
/// byte and the cache key does not depend on how the caller spelled the name.
/// The buffer is fixed; a name that does not fit is refused instead of cut.
#[derive(Clone, Copy, Debug)]
pub struct Name {
    bytes: [u8; MAX_NAME + 1],
    len: usize,
}

impl Name {
    /// An empty name, used as the starting point of the decoder.
    pub const fn empty() -> Self {
        Name {
            bytes: [0; MAX_NAME + 1],
            len: 0,
        }
    }

    /// The root name, `.`.
    pub const fn root() -> Self {
        let mut bytes = [0u8; MAX_NAME + 1];
        bytes[0] = 0;
        Name { bytes, len: 1 }
    }

    /// Parse presentation format. One trailing dot is accepted and means the
    /// same name as the form without it. Letters, digits, `-` and `_` are the
    /// allowed label characters; anything else is refused rather than sent.
    pub fn parse(text: &str) -> Result<Name, DnsError> {
        let trimmed = text.strip_suffix('.').unwrap_or(text);
        let mut name = Name::empty();
        if trimmed.is_empty() {
            return Ok(Name::root());
        }
        for label in trimmed.split('.') {
            let label = label.as_bytes();
            if label.is_empty() || label.len() > MAX_LABEL {
                return Err(DnsError::InvalidName);
            }
            for &byte in label {
                if !(byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_') {
                    return Err(DnsError::InvalidName);
                }
            }
            if name.len + 1 + label.len() + 1 > MAX_NAME {
                return Err(DnsError::InvalidName);
            }
            name.bytes[name.len] = label.len() as u8;
            name.len += 1;
            for &byte in label {
                name.bytes[name.len] = byte.to_ascii_lowercase();
                name.len += 1;
            }
        }
        if name.len + 1 > MAX_NAME {
            return Err(DnsError::InvalidName);
        }
        name.bytes[name.len] = 0;
        name.len += 1;
        Ok(name)
    }

    /// The wire bytes, root label included.
    pub fn as_wire(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// Write the presentation form (labels separated by dots, no trailing dot)
    /// into `out`. Returns the number of bytes written, or `None` when the
    /// buffer is too small or the stored wire name is malformed.
    pub fn write_text(&self, out: &mut [u8]) -> Option<usize> {
        let wire = self.as_wire();
        let mut index = 0usize;
        let mut written = 0usize;
        if wire.len() == 1 && wire[0] == 0 {
            if out.is_empty() {
                return None;
            }
            out[0] = b'.';
            return Some(1);
        }
        loop {
            let length = *wire.get(index)? as usize;
            index += 1;
            if length == 0 {
                break;
            }
            let end = index.checked_add(length)?;
            if end > wire.len() {
                return None;
            }
            if written != 0 {
                if written >= out.len() {
                    return None;
                }
                out[written] = b'.';
                written += 1;
            }
            if written.checked_add(length)? > out.len() {
                return None;
            }
            out[written..written + length].copy_from_slice(&wire[index..end]);
            written += length;
            index = end;
        }
        if written == 0 {
            None
        } else {
            Some(written)
        }
    }

    fn push_label(&mut self, label: &[u8]) -> Result<(), DnsError> {
        // One length byte, the label, and room for the root label that is
        // appended later. A name that would not fit is refused, never cut.
        if self.len + 1 + label.len() + 1 > MAX_NAME {
            return Err(DnsError::Malformed);
        }
        self.bytes[self.len] = label.len() as u8;
        self.len += 1;
        self.bytes[self.len..self.len + label.len()].copy_from_slice(label);
        self.len += label.len();
        Ok(())
    }

    fn push_root(&mut self) -> Result<(), DnsError> {
        if self.len + 1 > MAX_NAME {
            return Err(DnsError::Malformed);
        }
        self.bytes[self.len] = 0;
        self.len += 1;
        Ok(())
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.as_wire() == other.as_wire()
    }
}

impl Eq for Name {}

fn be16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn be32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// Read a name at `offset`, following compression pointers.
///
/// Returns the name and the offset just past the name as it was written at
/// `offset` — a pointer therefore counts as two bytes, not as the length of the
/// name it points at. A pointer must point strictly backwards: that alone makes
/// a loop impossible, and the pointer counter is the second guard. Every read is
/// checked against the packet before it happens, so a truncated name is an
/// error and not an index out of bounds.
pub fn read_name(bytes: &[u8], offset: usize) -> Result<(Name, usize), DnsError> {
    let mut name = Name::empty();
    let mut cursor = offset;
    let mut next: Option<usize> = None;
    let mut pointers = 0usize;
    loop {
        if cursor >= bytes.len() {
            return Err(DnsError::Malformed);
        }
        let first = bytes[cursor];
        match first & 0xC0 {
            0x00 => {
                let length = first as usize;
                if length == 0 {
                    name.push_root()?;
                    if next.is_none() {
                        next = Some(cursor + 1);
                    }
                    break;
                }
                let end = match cursor.checked_add(1 + length) {
                    Some(end) if end <= bytes.len() => end,
                    _ => return Err(DnsError::Malformed),
                };
                let mut label = [0u8; MAX_LABEL];
                for index in 0..length {
                    label[index] = bytes[cursor + 1 + index].to_ascii_lowercase();
                }
                name.push_label(&label[..length])?;
                cursor = end;
            }
            0xC0 => {
                if cursor + 1 >= bytes.len() {
                    return Err(DnsError::Malformed);
                }
                let target = (((first & 0x3F) as usize) << 8) | bytes[cursor + 1] as usize;
                // Backwards only, and never into the fixed header. A forward
                // or self pointer is refused before it is followed, so no
                // chain of pointers can cycle.
                if target < HEADER_LEN || target >= cursor {
                    return Err(DnsError::Malformed);
                }
                if next.is_none() {
                    next = Some(cursor + 2);
                }
                pointers += 1;
                if pointers > MAX_POINTERS {
                    return Err(DnsError::Malformed);
                }
                cursor = target;
            }
            _ => return Err(DnsError::Malformed),
        }
    }
    match next {
        Some(next) => Ok((name, next)),
        None => Err(DnsError::Malformed),
    }
}

/// The identification field of a packet, or `None` when there is no header.
pub fn query_id(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < HEADER_LEN {
        None
    } else {
        Some(be16(bytes, 0))
    }
}

/// Build one standard query: the caller's identification, one question, the
/// recursion-desired bit set and nothing else. Labels are written out in full;
/// a query never carries a compression pointer.
///
/// Returns the number of bytes written into `out`.
pub fn build_query(name: &str, qtype: u16, id: u16, out: &mut [u8]) -> Result<usize, DnsError> {
    let name = Name::parse(name)?;
    let question = name.as_wire().len() + 4;
    if out.len() < HEADER_LEN + question {
        return Err(DnsError::NoSpace);
    }
    out[0..2].copy_from_slice(&id.to_be_bytes());
    out[2] = FLAG_RD;
    out[3] = 0;
    out[4..6].copy_from_slice(&1u16.to_be_bytes());
    out[6..8].copy_from_slice(&0u16.to_be_bytes());
    out[8..10].copy_from_slice(&0u16.to_be_bytes());
    out[10..12].copy_from_slice(&0u16.to_be_bytes());
    let wire = name.as_wire();
    out[HEADER_LEN..HEADER_LEN + wire.len()].copy_from_slice(wire);
    let mut cursor = HEADER_LEN + wire.len();
    out[cursor..cursor + 2].copy_from_slice(&qtype.to_be_bytes());
    cursor += 2;
    out[cursor..cursor + 2].copy_from_slice(&CLASS_IN.to_be_bytes());
    cursor += 2;
    Ok(cursor)
}

/// A record of the answer section, as offsets into the packet.
#[derive(Clone, Copy)]
struct RecordRef {
    rtype: u16,
    class: u16,
    ttl: u32,
    rdata_start: usize,
    rdata_len: usize,
}

/// Walk the answer section and return the first record owned by `owner`.
fn find_record(
    bytes: &[u8],
    start: usize,
    count: u16,
    owner: &Name,
) -> Result<Option<RecordRef>, DnsError> {
    let mut cursor = start;
    for _ in 0..count {
        let (name, after) = read_name(bytes, cursor)?;
        cursor = after;
        let header_end = cursor.checked_add(10).ok_or(DnsError::Malformed)?;
        if header_end > bytes.len() {
            return Err(DnsError::Malformed);
        }
        let rtype = be16(bytes, cursor);
        let class = be16(bytes, cursor + 2);
        let ttl = be32(bytes, cursor + 4);
        let rdata_len = be16(bytes, cursor + 8) as usize;
        let rdata_start = cursor + 10;
        let rdata_end = rdata_start
            .checked_add(rdata_len)
            .filter(|end| *end <= bytes.len())
            .ok_or(DnsError::Malformed)?;
        if &name == owner {
            return Ok(Some(RecordRef {
                rtype,
                class,
                ttl,
                rdata_start,
                rdata_len,
            }));
        }
        cursor = rdata_end;
    }
    Ok(None)
}

/// A resolved answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    /// The A record, when the answer carried one.
    pub address: Option<[u8; 4]>,
    /// The AAAA record, when the answer carried one.
    pub address_v6: Option<[u8; 16]>,
    /// TTL of the record the address came from.
    pub ttl: u32,
    /// CNAME hops followed to reach it.
    pub cname_hops: usize,
    /// The question as the server echoed it, lower case.
    pub question: Name,
}

/// Parse one response and return the address it carries for `qtype`.
///
/// Errors: `malformed answer` for a packet that does not decode (wrong
/// identification, wrong shape, a pointer that does not point backwards, a
/// record whose length runs past the packet, a CNAME chain deeper than
/// [`MAX_CNAME_HOPS`], or no record for the question), `name not found` for
/// NXDOMAIN and `server failure` for SERVFAIL, NOTIMP and REFUSED.
pub fn parse_answer(bytes: &[u8], expected_id: u16, qtype: u16) -> Result<Answer, DnsError> {
    if bytes.len() < HEADER_LEN {
        return Err(DnsError::Malformed);
    }
    if be16(bytes, 0) != expected_id {
        return Err(DnsError::Malformed);
    }
    let flags = bytes[2];
    if flags & FLAG_QR == 0 || flags & FLAG_OPCODE != 0 || flags & FLAG_TC != 0 {
        return Err(DnsError::Malformed);
    }
    match bytes[3] & 0x0F {
        RCODE_NOERROR => {}
        RCODE_NXDOMAIN => return Err(DnsError::NameNotFound),
        RCODE_SERVFAIL | RCODE_NOTIMP | RCODE_REFUSED => return Err(DnsError::ServerFailure),
        _ => return Err(DnsError::Malformed),
    }
    if be16(bytes, 4) != 1 {
        return Err(DnsError::Malformed);
    }
    let answers = be16(bytes, 6);
    let (question, cursor) = read_name(bytes, HEADER_LEN)?;
    let question_end = cursor.checked_add(4).ok_or(DnsError::Malformed)?;
    if question_end > bytes.len() {
        return Err(DnsError::Malformed);
    }
    if be16(bytes, cursor) != qtype || be16(bytes, cursor + 2) != CLASS_IN {
        return Err(DnsError::Malformed);
    }
    let answers_start = cursor + 4;

    let mut current = question;
    let mut hops = 0usize;
    loop {
        let record = match find_record(bytes, answers_start, answers, &current)? {
            Some(record) => record,
            None => return Err(DnsError::Malformed),
        };
        if record.class != CLASS_IN {
            return Err(DnsError::Malformed);
        }
        if record.rtype == qtype {
            let end = record
                .rdata_start
                .checked_add(record.rdata_len)
                .filter(|end| *end <= bytes.len())
                .ok_or(DnsError::Malformed)?;
            let rdata = &bytes[record.rdata_start..end];
            let mut answer = Answer {
                address: None,
                address_v6: None,
                ttl: record.ttl,
                cname_hops: hops,
                question,
            };
            match qtype {
                TYPE_A => {
                    if rdata.len() != 4 {
                        return Err(DnsError::Malformed);
                    }
                    let mut address = [0u8; 4];
                    address.copy_from_slice(rdata);
                    answer.address = Some(address);
                }
                TYPE_AAAA => {
                    if rdata.len() != 16 {
                        return Err(DnsError::Malformed);
                    }
                    let mut address = [0u8; 16];
                    address.copy_from_slice(rdata);
                    answer.address_v6 = Some(address);
                }
                _ => return Err(DnsError::Malformed),
            }
            return Ok(answer);
        }
        if record.rtype != TYPE_CNAME {
            return Err(DnsError::Malformed);
        }
        if hops == MAX_CNAME_HOPS {
            return Err(DnsError::Malformed);
        }
        let (target, consumed) = read_name(bytes, record.rdata_start)?;
        // The CNAME rdata is exactly one name: a compressed pointer costs two
        // bytes, an uncompressed name ends at its root label. It must finish
        // exactly where the announced record length ends.
        let rdata_end = record
            .rdata_start
            .checked_add(record.rdata_len)
            .ok_or(DnsError::Malformed)?;
        if consumed != rdata_end {
            return Err(DnsError::Malformed);
        }
        current = target;
        hops += 1;
    }
}

#[derive(Clone, Copy)]
struct Entry {
    name: Name,
    qtype: u16,
    address: [u8; 16],
    expires_at: u64,
    order: u64,
}

/// One live cache entry as the shell reports it. IPv4 entries fill `address`;
/// IPv6 entries fill `address_v6` and keep the first four bytes in `address`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheEntry {
    pub name: Name,
    pub qtype: u16,
    pub address: [u8; 4],
    pub address_v6: Option<[u8; 16]>,
    pub remaining_ms: u64,
}

/// Counters and occupancy of the cache, for a status line.
#[derive(Clone, Copy)]
pub struct CacheStats {
    /// Entries that have not expired at the time of the call.
    pub entries: usize,
    pub capacity: usize,
    pub hits: u64,
    pub misses: u64,
    pub inserts: u64,
    pub evictions: u64,
    pub expired: u64,
    pub zero_ttl: u64,
}

/// A fixed table of name to address mappings that expire from the record TTL.
///
/// At most [`MAX_CACHE_ENTRIES`] entries. A full table evicts the oldest
/// insertion, so the cache replacement order is predictable and bounded. An
/// entry expires at `now >= stored_at + ttl * 1000 ms`; a TTL of zero is a
/// record the server does not want cached and is counted, not stored.
pub struct Cache {
    entries: [Option<Entry>; MAX_CACHE_ENTRIES],
    next_order: u64,
    hits: u64,
    misses: u64,
    inserts: u64,
    evictions: u64,
    expired: u64,
    zero_ttl: u64,
}

impl Cache {
    pub const fn new() -> Self {
        Cache {
            entries: [None; MAX_CACHE_ENTRIES],
            next_order: 0,
            hits: 0,
            misses: 0,
            inserts: 0,
            evictions: 0,
            expired: 0,
            zero_ttl: 0,
        }
    }

    /// Address for `name`, or `None`. An expired entry is dropped on the way.
    pub fn lookup(&mut self, name: &str, qtype: u16, now_ms: u64) -> Option<[u8; 4]> {
        let bytes = self.lookup_bytes(name, qtype, now_ms)?;
        Some([bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    /// IPv6 address for `name`, or `None`. An expired entry is dropped.
    pub fn lookup_v6(&mut self, name: &str, now_ms: u64) -> Option<[u8; 16]> {
        self.lookup_bytes(name, TYPE_AAAA, now_ms)
    }

    fn lookup_bytes(&mut self, name: &str, qtype: u16, now_ms: u64) -> Option<[u8; 16]> {
        let key = match Name::parse(name) {
            Ok(key) => key,
            Err(_) => {
                self.misses += 1;
                return None;
            }
        };
        for index in 0..MAX_CACHE_ENTRIES {
            let entry = match self.entries[index] {
                Some(entry) => entry,
                None => continue,
            };
            if entry.qtype != qtype || entry.name != key {
                continue;
            }
            if now_ms < entry.expires_at {
                self.hits += 1;
                return Some(entry.address);
            }
            self.entries[index] = None;
            self.expired += 1;
            self.misses += 1;
            return None;
        }
        self.misses += 1;
        None
    }

    /// Store one address with the TTL the record carried. Returns whether the
    /// entry is now cached.
    pub fn insert(
        &mut self,
        name: &str,
        qtype: u16,
        address: [u8; 4],
        ttl: u32,
        now_ms: u64,
    ) -> bool {
        let mut full = [0u8; 16];
        full[..4].copy_from_slice(&address);
        self.insert_bytes(name, qtype, full, ttl, now_ms)
    }

    /// Store one IPv6 address with the TTL the record carried.
    pub fn insert_v6(
        &mut self,
        name: &str,
        address: [u8; 16],
        ttl: u32,
        now_ms: u64,
    ) -> bool {
        self.insert_bytes(name, TYPE_AAAA, address, ttl, now_ms)
    }

    fn insert_bytes(
        &mut self,
        name: &str,
        qtype: u16,
        address: [u8; 16],
        ttl: u32,
        now_ms: u64,
    ) -> bool {
        let key = match Name::parse(name) {
            Ok(key) => key,
            Err(_) => return false,
        };
        self.store(&key, qtype, address, ttl, now_ms)
    }

    /// Store one address using an already decoded name. The cache keeps at
    /// most [`MAX_CACHE_ENTRIES`] entries and replaces the oldest insertion
    /// when the table is full.
    pub fn insert_name(
        &mut self,
        key: &Name,
        qtype: u16,
        address: [u8; 4],
        ttl: u32,
        now_ms: u64,
    ) -> bool {
        let mut full = [0u8; 16];
        full[..4].copy_from_slice(&address);
        self.store(key, qtype, full, ttl, now_ms)
    }

    /// Store one IPv6 address using an already decoded name.
    pub fn insert_name_v6(
        &mut self,
        key: &Name,
        address: [u8; 16],
        ttl: u32,
        now_ms: u64,
    ) -> bool {
        self.store(key, TYPE_AAAA, address, ttl, now_ms)
    }

    fn store(
        &mut self,
        key: &Name,
        qtype: u16,
        address: [u8; 16],
        ttl: u32,
        now_ms: u64,
    ) -> bool {
        if ttl == 0 {
            self.zero_ttl += 1;
            return false;
        }
        let expires_at = now_ms.saturating_add((ttl as u64).saturating_mul(1000));
        let mut slot = None;
        let mut oldest = 0usize;
        let mut oldest_order = u64::MAX;
        for index in 0..MAX_CACHE_ENTRIES {
            match self.entries[index] {
                Some(entry) => {
                    if entry.name == *key && entry.qtype == qtype {
                        slot = Some(index);
                        break;
                    }
                    if entry.order < oldest_order {
                        oldest_order = entry.order;
                        oldest = index;
                    }
                }
                None => {
                    slot = Some(index);
                    break;
                }
            }
        }
        let index = match slot {
            Some(index) => index,
            None => {
                self.evictions += 1;
                oldest
            }
        };
        let order = self.next_order;
        self.next_order = self.next_order.saturating_add(1);
        self.entries[index] = Some(Entry {
            name: *key,
            qtype,
            address,
            expires_at,
            order,
        });
        self.inserts += 1;
        true
    }

    /// One live entry at `index`, with the TTL still remaining at `now_ms`.
    pub fn at(&self, index: usize, now_ms: u64) -> Option<CacheEntry> {
        let entry = self.entries.get(index)?.as_ref()?;
        if now_ms >= entry.expires_at {
            return None;
        }
        Some(CacheEntry {
            name: entry.name,
            qtype: entry.qtype,
            address: [
                entry.address[0],
                entry.address[1],
                entry.address[2],
                entry.address[3],
            ],
            address_v6: if entry.qtype == TYPE_AAAA {
                Some(entry.address)
            } else {
                None
            },
            remaining_ms: entry.expires_at - now_ms,
        })
    }

    /// Live entries at `now_ms`.
    pub fn len(&self, now_ms: u64) -> usize {
        let mut live = 0usize;
        for entry in self.entries.iter().flatten() {
            if now_ms < entry.expires_at {
                live += 1;
            }
        }
        live
    }

    pub fn stats(&mut self, now_ms: u64) -> CacheStats {
        CacheStats {
            entries: self.len(now_ms),
            capacity: MAX_CACHE_ENTRIES,
            hits: self.hits,
            misses: self.misses,
            inserts: self.inserts,
            evictions: self.evictions,
            expired: self.expired,
            zero_ttl: self.zero_ttl,
        }
    }

    pub fn clear(&mut self) {
        self.entries = [None; MAX_CACHE_ENTRIES];
        self.next_order = 0;
    }
}

/// The DNS client state machine, driven by the kernel's network tick.
///
/// One query moves through `Idle -> Sending -> Waiting -> Done | Error`.
/// `Sending` asks the caller to transmit the stored query; after a successful
/// send `on_sent` moves it to `Waiting`. If an attempt times out, `tick` either
/// returns `Send` for the next retry or finishes with `Timeout` after the last
/// attempt. A malformed response or a server error finishes immediately.
///
/// Time schedule: the first attempt waits [`QUERY_TIMEOUT_MS`] (1 s), then the
/// two retries wait 1 s and 3 s ([`RETRY_TIMEOUTS_MS`]). The total is bounded by
/// [`TOTAL_TIMEOUT_MS`] (5 s).
pub const QUERY_TIMEOUT_MS: u64 = 1_000;
/// Timeouts for the two retries: 1 s, then 3 s.
pub const RETRY_TIMEOUTS_MS: [u64; 2] = [1_000, 3_000];
/// First attempt plus two retries.
pub const ATTEMPTS: usize = 3;
/// Worst-case wall time of one query.
pub const TOTAL_TIMEOUT_MS: u64 = QUERY_TIMEOUT_MS + RETRY_TIMEOUTS_MS[0] + RETRY_TIMEOUTS_MS[1];
/// Largest query packet the state machine stores.
pub const QUERY_MAX: usize = 512;

/// Timeout for attempt `attempt`, zero-based.
pub const fn attempt_timeout_ms(attempt: usize) -> u64 {
    match attempt {
        0 => QUERY_TIMEOUT_MS,
        1 => RETRY_TIMEOUTS_MS[0],
        2 => RETRY_TIMEOUTS_MS[1],
        _ => RETRY_TIMEOUTS_MS[1],
    }
}

/// States of the DNS query state machine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResolverState {
    Idle,
    Sending,
    Waiting,
    Done,
    Error,
}

/// What the state machine wants the network tick to do next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum QueryTick {
    Idle,
    Send,
    Waiting,
    Finished(Result<Answer, DnsError>),
}

/// One DNS query: packet bytes, transaction id, deadline and result.
pub struct Query {
    state: ResolverState,
    id: u16,
    qtype: u16,
    question: Name,
    packet: [u8; QUERY_MAX],
    packet_len: usize,
    attempt: usize,
    deadline_ms: u64,
    result: Option<Result<Answer, DnsError>>,
}

impl Query {
    pub const fn new() -> Self {
        Query {
            state: ResolverState::Idle,
            id: 0,
            qtype: TYPE_A,
            question: Name::empty(),
            packet: [0; QUERY_MAX],
            packet_len: 0,
            attempt: 0,
            deadline_ms: 0,
            result: None,
        }
    }

    pub fn state(&self) -> ResolverState {
        self.state
    }

    pub fn id(&self) -> u16 {
        self.id
    }

    pub fn qtype(&self) -> u16 {
        self.qtype
    }

    pub fn question(&self) -> Name {
        self.question
    }

    pub fn query_bytes(&self) -> &[u8] {
        &self.packet[..self.packet_len]
    }

    pub fn attempt(&self) -> usize {
        self.attempt
    }

    pub fn deadline_ms(&self) -> u64 {
        self.deadline_ms
    }

    pub fn result(&self) -> Option<Result<Answer, DnsError>> {
        self.result
    }

    fn finish(&mut self, result: Result<Answer, DnsError>) {
        self.result = Some(result);
        self.state = if result.is_ok() {
            ResolverState::Done
        } else {
            ResolverState::Error
        };
    }

    /// Start a query and move to `Sending`. An invalid name finishes in
    /// `Error` and returns the reason.
    pub fn start(&mut self, name: &str, qtype: u16, id: u16, now_ms: u64) -> Result<(), DnsError> {
        let question = match Name::parse(name) {
            Ok(question) => question,
            Err(error) => {
                self.finish(Err(error));
                return Err(error);
            }
        };
        let mut packet = [0u8; QUERY_MAX];
        let length = match build_query(name, qtype, id, &mut packet) {
            Ok(length) => length,
            Err(error) => {
                self.finish(Err(error));
                return Err(error);
            }
        };
        self.id = id;
        self.qtype = qtype;
        self.question = question;
        self.packet = packet;
        self.packet_len = length;
        self.attempt = 0;
        self.deadline_ms = now_ms.saturating_add(attempt_timeout_ms(0));
        self.result = None;
        self.state = ResolverState::Sending;
        Ok(())
    }

    /// Advance the state machine to `now_ms`. `Send` means the caller should
    /// transmit [`Self::query_bytes`] and then call [`Self::on_sent`].
    pub fn tick(&mut self, now_ms: u64) -> QueryTick {
        match self.state {
            ResolverState::Idle => QueryTick::Idle,
            ResolverState::Sending => {
                if now_ms >= self.deadline_ms {
                    self.advance_attempt(now_ms)
                } else {
                    QueryTick::Send
                }
            }
            ResolverState::Waiting => {
                if now_ms >= self.deadline_ms {
                    self.advance_attempt(now_ms)
                } else {
                    QueryTick::Waiting
                }
            }
            ResolverState::Done | ResolverState::Error => {
                QueryTick::Finished(self.result.unwrap_or(Err(DnsError::Malformed)))
            }
        }
    }

    fn advance_attempt(&mut self, now_ms: u64) -> QueryTick {
        if self.attempt + 1 >= ATTEMPTS {
            self.finish(Err(DnsError::Timeout));
            return QueryTick::Finished(Err(DnsError::Timeout));
        }
        self.attempt += 1;
        self.deadline_ms = now_ms.saturating_add(attempt_timeout_ms(self.attempt));
        self.state = ResolverState::Sending;
        QueryTick::Send
    }

    /// Outcome of one transmit from `Sending`. A failed transmit ends the query
    /// as `Unavailable`; a sent query waits for its answer or deadline.
    pub fn on_sent(&mut self, ok: bool, _now_ms: u64) {
        if self.state != ResolverState::Sending {
            return;
        }
        if ok {
            self.state = ResolverState::Waiting;
        } else {
            self.finish(Err(DnsError::Unavailable));
        }
    }

    /// Handle one received datagram. Returns `true` when it matched this query
    /// (a matching answer, a matching server error, or a malformed packet with
    /// our identification). A datagram for another id is ignored.
    pub fn on_packet(&mut self, payload: &[u8]) -> bool {
        match self.state {
            ResolverState::Idle | ResolverState::Done | ResolverState::Error => return false,
            ResolverState::Sending | ResolverState::Waiting => {}
        }
        if payload.len() < HEADER_LEN {
            if payload.len() >= 2 && be16(payload, 0) != self.id {
                return false;
            }
            self.finish(Err(DnsError::Malformed));
            return true;
        }
        if be16(payload, 0) != self.id {
            return false;
        }
        match parse_answer(payload, self.id, self.qtype) {
            Ok(answer) => {
                if answer.question != self.question {
                    self.finish(Err(DnsError::Malformed));
                    return true;
                }
                self.finish(Ok(answer));
                true
            }
            Err(error @ (DnsError::NameNotFound | DnsError::ServerFailure)) => {
                self.finish(Err(error));
                true
            }
            Err(_) => {
                self.finish(Err(DnsError::Malformed));
                true
            }
        }
    }
}
