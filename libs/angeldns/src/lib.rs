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
            if name.len + 1 + label.len() + 1 > MAX_NAME + 1 {
                return Err(DnsError::InvalidName);
            }
            name.bytes[name.len] = label.len() as u8;
            name.len += 1;
            for &byte in label {
                name.bytes[name.len] = byte.to_ascii_lowercase();
                name.len += 1;
            }
        }
        if name.len + 1 > MAX_NAME + 1 {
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

    fn push_label(&mut self, label: &[u8]) -> Result<(), DnsError> {
        // One length byte, the label, and room for the root label that is
        // appended later. A name that would not fit is refused, never cut.
        if self.len + 1 + label.len() + 1 > MAX_NAME + 1 {
            return Err(DnsError::Malformed);
        }
        self.bytes[self.len] = label.len() as u8;
        self.len += 1;
        self.bytes[self.len..self.len + label.len()].copy_from_slice(label);
        self.len += label.len();
        Ok(())
    }

    fn push_root(&mut self) -> Result<(), DnsError> {
        if self.len + 1 > MAX_NAME + 1 {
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
                // Backwards only. A forward or self pointer is refused before
                // it is followed, so no chain of pointers can cycle.
                if target >= cursor {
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
        if cursor + 10 > bytes.len() {
            return Err(DnsError::Malformed);
        }
        let rtype = be16(bytes, cursor);
        let ttl = be32(bytes, cursor + 4);
        let rdata_len = be16(bytes, cursor + 8) as usize;
        let rdata_start = cursor + 10;
        let rdata_end = match rdata_start.checked_add(rdata_len) {
            Some(end) if end <= bytes.len() => end,
            _ => return Err(DnsError::Malformed),
        };
        if &name == owner {
            return Ok(Some(RecordRef {
                rtype,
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
    if cursor + 4 > bytes.len() {
        return Err(DnsError::Malformed);
    }
    if be16(bytes, cursor) != qtype {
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
        if record.rtype == qtype {
            let end = record.rdata_start + record.rdata_len;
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
        // A compressed target is two bytes; an uncompressed one must stay
        // inside the record it was announced in.
        if consumed > record.rdata_start + record.rdata_len {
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
    address: [u8; 4],
    expires_at: u64,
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
/// At most [`MAX_CACHE_ENTRIES`] entries. A full table evicts the entry that
/// expires first, so a name with a long TTL survives a burst of short ones. An
/// entry expires at `now >= stored_at + ttl * 1000 ms`; a TTL of zero is a
/// record the server does not want cached and is counted, not stored.
pub struct Cache {
    entries: [Option<Entry>; MAX_CACHE_ENTRIES],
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
        if ttl == 0 {
            self.zero_ttl += 1;
            return false;
        }
        let key = match Name::parse(name) {
            Ok(key) => key,
            Err(_) => return false,
        };
        let expires_at = now_ms.saturating_add((ttl as u64).saturating_mul(1000));
        let mut slot = None;
        let mut soonest = 0usize;
        let mut soonest_at = u64::MAX;
        for index in 0..MAX_CACHE_ENTRIES {
            match self.entries[index] {
                Some(entry) => {
                    if entry.name == key && entry.qtype == qtype {
                        slot = Some(index);
                        break;
                    }
                    if entry.expires_at < soonest_at {
                        soonest_at = entry.expires_at;
                        soonest = index;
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
                soonest
            }
        };
        self.entries[index] = Some(Entry {
            name: key,
            qtype,
            address,
            expires_at,
        });
        self.inserts += 1;
        true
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
    }
}
