//! Host tests for the DNS codec and cache.
//!
//! Every packet below is written out byte for byte, captured from a real
//! exchange and edited where the case needs it. Nothing here needs a kernel, a
//! socket or a network: these are the bytes a resolver has to survive.
//!
//!   cargo test -p angeldns --target x86_64-unknown-linux-gnu

use angeldns::{
    build_query, parse_answer, query_id, Answer, Cache, DnsError, Name, Query, QueryTick,
    ResolverState, ATTEMPTS, CLASS_IN, FLAG_RD, HEADER_LEN, MAX_CACHE_ENTRIES, MAX_CNAME_HOPS,
    QUERY_TIMEOUT_MS, RCODE_NXDOMAIN, RCODE_SERVFAIL, RETRY_TIMEOUTS_MS, TOTAL_TIMEOUT_MS, TYPE_A,
    TYPE_AAAA, TYPE_CNAME,
};

// --- Packets --------------------------------------------------------------

/// A good answer: one question, one A record, TTL 300 s.
///
///   id 0x1234  flags 0x8180 (response, recursion desired and available)
///   question: angel.example A IN
///   answer:   angel.example 300 IN A 93.184.216.34
const GOOD_A: &[u8] = &[
    0x12, 0x34, // identification
    0x81, 0x80, // response, RD, RA, rcode 0
    0x00, 0x01, // one question
    0x00, 0x01, // one answer
    0x00, 0x00, // no authority records
    0x00, 0x00, // no additional records
    0x05, b'a', b'n', b'g', b'e', b'l', // "angel"
    0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', // "example"
    0x00, // root label
    0x00, 0x01, // type A
    0x00, 0x01, // class IN
    0xc0, 0x0c, // owner: pointer to the question name at offset 12
    0x00, 0x01, // type A
    0x00, 0x01, // class IN
    0x00, 0x00, 0x01, 0x2c, // TTL 300
    0x00, 0x04, // rdlength
    0x5d, 0xb8, 0xd8, 0x22, // 93.184.216.34
];

/// A CNAME chain: www.example.test -> edge.cdn.test -> 203.0.113.9.
///
/// The second owner name is a pointer to the target name inside the first
/// record's rdata, so the parser has to resolve one pointer to compare names.
const CNAME_CHAIN: &[u8] = &[
    0x22, 0x22, // identification
    0x81, 0x80, // response, RD, RA
    0x00, 0x01, // one question
    0x00, 0x02, // two answers
    0x00, 0x00, 0x00, 0x00, 0x03, b'w', b'w', b'w', // "www"
    0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', // "example"
    0x04, b't', b'e', b's', b't', // "test"
    0x00, 0x00, 0x01, // type A
    0x00, 0x01, // class IN
    0xc0, 0x0c, // owner: www.example.test
    0x00, 0x05, // type CNAME
    0x00, 0x01, // class IN
    0x00, 0x00, 0x00, 0x3c, // TTL 60
    0x00, 0x0f, // rdlength 15
    0x04, b'e', b'd', b'g', b'e', // "edge"
    0x03, b'c', b'd', b'n', // "cdn"
    0x04, b't', b'e', b's', b't', // "test"
    0x00, // root label of edge.cdn.test
    0xc0, 0x2e, // owner: pointer to offset 46, "edge.cdn.test"
    0x00, 0x01, // type A
    0x00, 0x01, // class IN
    0x00, 0x00, 0x00, 0x1e, // TTL 30
    0x00, 0x04, // rdlength
    0xcb, 0x00, 0x71, 0x09, // 203.0.113.9
];

/// A compressed name that follows two pointers: a.b.test -> c.b.test -> A.
///
/// The owner of the second record points at "c" plus a pointer to "b.test", so
/// decoding it follows a pointer, then a second pointer.
const POINTER_TWICE: &[u8] = &[
    0x33, 0x33, // identification
    0x81, 0x80, // response, RD, RA
    0x00, 0x01, // one question
    0x00, 0x02, // two answers
    0x00, 0x00, 0x00, 0x00, 0x01, b'a', // "a"
    0x01, b'b', // "b"
    0x04, b't', b'e', b's', b't', // "test"
    0x00, 0x00, 0x01, // type A
    0x00, 0x01, // class IN
    0xc0, 0x0c, // owner: a.b.test
    0x00, 0x05, // type CNAME
    0x00, 0x01, // class IN
    0x00, 0x00, 0x00, 0x05, // TTL 5
    0x00, 0x04, // rdlength 4
    0x01, b'c', // "c"
    0xc0, 0x0e, // pointer to offset 14, "b.test"
    0xc0, 0x26, // owner: pointer to offset 38, which itself ends in a pointer
    0x00, 0x01, // type A
    0x00, 0x01, // class IN
    0x00, 0x00, 0x00, 0x3c, // TTL 60
    0x00, 0x04, // rdlength
    0xcb, 0x00, 0x71, 0x63, // 203.0.113.99
];

/// A question for "loop.test" with one answer; the owner pointer is the caller's
/// choice, so one array covers a self pointer, a forward pointer and a cycle.
fn loop_packet(first_owner: [u8; 2], second_owner: [u8; 2], answers: u16) -> Vec<u8> {
    let mut packet = vec![
        0x44,
        0x44, // identification
        0x81,
        0x80, // response, RD, RA
        0x00,
        0x01, // one question
        (answers >> 8) as u8,
        (answers & 0xFF) as u8,
        0x00,
        0x00,
        0x00,
        0x00,
        0x04,
        b'l',
        b'o',
        b'o',
        b'p', // "loop"
        0x04,
        b't',
        b'e',
        b's',
        b't', // "test"
        0x00,
        0x00,
        0x01, // type A
        0x00,
        0x01, // class IN
    ];
    // First answer at offset 27.
    packet.extend_from_slice(&first_owner);
    packet.extend_from_slice(&[0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c]);
    packet.extend_from_slice(&[0x00, 0x04, 0x7f, 0x00, 0x00, 0x01]);
    if answers > 1 {
        packet.extend_from_slice(&second_owner);
        packet.extend_from_slice(&[0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c]);
        packet.extend_from_slice(&[0x00, 0x04, 0x7f, 0x00, 0x00, 0x02]);
    }
    packet
}

/// A packet whose header carries `rcode` and no answer records.
fn error_packet(id: u16, rcode: u8) -> Vec<u8> {
    vec![
        (id >> 8) as u8,
        (id & 0xFF) as u8,
        0x81,
        0x80 | (rcode & 0x0F),
        0x00,
        0x01, // one question
        0x00,
        0x00, // no answers
        0x00,
        0x00,
        0x00,
        0x00,
        0x05,
        b'a',
        b'n',
        b'g',
        b'e',
        b'l',
        0x07,
        b'e',
        b'x',
        b'a',
        b'm',
        b'p',
        b'l',
        b'e',
        0x00,
        0x00,
        0x01, // type A
        0x00,
        0x01, // class IN
    ]
}

/// A good AAAA answer for angel.example with a 600 s TTL.
const GOOD_AAAA: &[u8] = &[
    0x99, 0x99, // identification
    0x81, 0x80, // response, RD, RA
    0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x05, b'a', b'n', b'g', b'e', b'l', 0x07, b'e',
    b'x', b'a', b'm', b'p', b'l', b'e', 0x00, 0x00, 0x1c, // type AAAA
    0x00, 0x01, // class IN
    0xc0, 0x0c, // owner: the question name
    0x00, 0x1c, // type AAAA
    0x00, 0x01, // class IN
    0x00, 0x00, 0x02, 0x58, // TTL 600
    0x00, 0x10, // rdlength 16
    0x20, 0x01, 0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00, // 2001:db8::
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];

// --- Query builder --------------------------------------------------------

#[test]
fn query_has_one_question_and_recursion_desired() {
    let mut out = [0u8; 512];
    let length = build_query("Angel.Example", TYPE_A, 0xBEEF, &mut out).expect("query built");
    // Twelve header bytes, the 15 bytes of the name, type and class.
    assert_eq!(length, HEADER_LEN + 15 + 4);
    assert_eq!(&out[0..2], &[0xBE, 0xEF], "identification is the caller's");
    assert_eq!(out[2], FLAG_RD, "only recursion desired is set");
    assert_eq!(out[3], 0x00, "no response bits are set");
    assert_eq!(&out[4..6], &[0x00, 0x01], "one question");
    assert_eq!(&out[6..8], &[0x00, 0x00], "no answers announced");
    assert_eq!(&out[8..10], &[0x00, 0x00], "no authority records");
    assert_eq!(&out[10..12], &[0x00, 0x00], "no additional records");
    assert_eq!(&out[12..14], &[0x05, b'a'], "labels are lower case");
    assert_eq!(&out[length - 4..length - 2], &TYPE_A.to_be_bytes());
    assert_eq!(&out[length - 2..length], &CLASS_IN.to_be_bytes());
}

#[test]
fn trailing_dot_names_the_same_host() {
    let mut plain = [0u8; 128];
    let mut dotted = [0u8; 128];
    let plain_len = build_query("angel.example", TYPE_A, 7, &mut plain).expect("built");
    let dotted_len = build_query("angel.example.", TYPE_A, 7, &mut dotted).expect("built");
    assert_eq!(plain_len, dotted_len);
    assert_eq!(&plain[..plain_len], &dotted[..dotted_len]);
}

#[test]
fn builder_refuses_a_name_it_cannot_send() {
    let mut out = [0u8; 512];
    assert_eq!(
        build_query("angel..example", TYPE_A, 1, &mut out),
        Err(DnsError::InvalidName)
    );
    assert_eq!(
        build_query("angel/example", TYPE_A, 1, &mut out),
        Err(DnsError::InvalidName)
    );
    let long_label = "a".repeat(64);
    assert_eq!(
        build_query(&long_label, TYPE_A, 1, &mut out),
        Err(DnsError::InvalidName)
    );
    let mut small = [0u8; HEADER_LEN];
    assert_eq!(
        build_query("angel.example", TYPE_A, 1, &mut small),
        Err(DnsError::NoSpace)
    );
}

#[test]
fn query_id_reads_the_identification() {
    assert_eq!(query_id(GOOD_A), Some(0x1234));
    assert_eq!(query_id(&[]), None);
    assert_eq!(query_id(&GOOD_A[..11]), None);
}

// --- Response parsing -----------------------------------------------------

#[test]
fn good_a_answer_yields_the_address() {
    let answer: Answer = parse_answer(GOOD_A, 0x1234, TYPE_A).expect("parsed");
    assert_eq!(answer.address, Some([93, 184, 216, 34]));
    assert_eq!(answer.address_v6, None);
    assert_eq!(answer.ttl, 300);
    assert_eq!(answer.cname_hops, 0);
    assert_eq!(answer.question, Name::parse("angel.example").expect("name"));
}

#[test]
fn aaaa_answer_is_parsed() {
    let answer = parse_answer(GOOD_AAAA, 0x9999, TYPE_AAAA).expect("parsed");
    assert_eq!(answer.address, None);
    assert_eq!(
        answer.address_v6,
        Some([0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1])
    );
    assert_eq!(answer.ttl, 600);
    // The same packet asked as A carries no A record for the question.
    assert_eq!(
        parse_answer(GOOD_AAAA, 0x9999, TYPE_A),
        Err(DnsError::Malformed)
    );
}

#[test]
fn cname_chain_is_followed() {
    let answer = parse_answer(CNAME_CHAIN, 0x2222, TYPE_A).expect("parsed");
    assert_eq!(answer.address, Some([203, 0, 113, 9]));
    assert_eq!(answer.cname_hops, 1);
    assert_eq!(answer.ttl, 30, "the address record's TTL, not the alias's");
    assert_eq!(
        answer.question,
        Name::parse("www.example.test").expect("name")
    );
}

#[test]
fn compressed_name_follows_two_pointers() {
    let answer = parse_answer(POINTER_TWICE, 0x3333, TYPE_A).expect("parsed");
    assert_eq!(answer.address, Some([203, 0, 113, 99]));
    assert_eq!(answer.cname_hops, 1);
    let (name, next) = angeldns::read_name(POINTER_TWICE, 42).expect("owner decoded");
    assert_eq!(name, Name::parse("c.b.test").expect("name"));
    assert_eq!(next, 44, "a pointer costs two bytes");
}

#[test]
fn pointer_loop_is_refused() {
    // A pointer to itself.
    let mut packet = loop_packet([0xc0, 0x1b], [0xc0, 0x1b], 1);
    assert_eq!(
        parse_answer(&packet, 0x4444, TYPE_A),
        Err(DnsError::Malformed)
    );
    // A pointer into the future.
    packet = loop_packet([0xc0, 0x30], [0xc0, 0x30], 1);
    assert_eq!(
        parse_answer(&packet, 0x4444, TYPE_A),
        Err(DnsError::Malformed)
    );
    // Two pointers that would point at each other: the first one already points
    // forward, so it is refused before the second is read.
    let cycle = loop_packet([0xc0, 0x1d], [0xc0, 0x1b], 2);
    assert_eq!(
        parse_answer(&cycle, 0x4444, TYPE_A),
        Err(DnsError::Malformed)
    );
    // The decoder refuses the same pointer on its own.
    let self_pointer = loop_packet([0xc0, 0x1b], [0, 0], 1);
    assert!(angeldns::read_name(&self_pointer, 27).is_err());
    assert!(angeldns::read_name(&good_pointer_packet(), 27).is_ok());
}

/// The loop packet with an answer owner that points at the question name, so the
/// same decoder call succeeds when the pointer is legal.
fn good_pointer_packet() -> Vec<u8> {
    loop_packet([0xc0, 0x0c], [0, 0], 1)
}

#[test]
fn cname_cycle_hits_the_depth_limit() {
    // Two records that alias each other: loop.test -> next.loop.test and back.
    let mut packet = vec![
        0x55, 0x55, 0x81, 0x80, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x04, b'l', b'o',
        b'o', b'p', 0x00, // "loop"
        0x00, 0x01, 0x00, 0x01,
    ];
    // The question is "loop" so its name is 7 bytes: 12..19, type at 19.
    // First answer at 23: loop -> next.loop (uncompressed, 11 bytes).
    packet.extend_from_slice(&[0xc0, 0x0c, 0x00, 0x05, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c]);
    packet.extend_from_slice(&[0x00, 0x06]);
    packet.extend_from_slice(&[0x04, b'n', b'e', b'x', b't', 0xc0, 0x0c]);
    // Second answer at 41: next.loop -> loop (pointer back to the question).
    packet.extend_from_slice(&[0x04, b'n', b'e', b'x', b't', 0xc0, 0x0c]);
    packet.extend_from_slice(&[0x00, 0x05, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c]);
    packet.extend_from_slice(&[0x00, 0x02, 0xc0, 0x0c]);
    assert_eq!(packet.len(), 60, "two whole records fit the packet");
    assert_eq!(
        parse_answer(&packet, 0x5555, TYPE_A),
        Err(DnsError::Malformed)
    );
    assert_eq!(MAX_CNAME_HOPS, 8);
}

#[test]
fn truncated_packet_is_refused() {
    assert_eq!(
        parse_answer(&GOOD_A[..8], 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    assert_eq!(
        parse_answer(&GOOD_A[..HEADER_LEN], 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    // Cut inside the address: the record announces four bytes, two are there.
    assert_eq!(
        parse_answer(&GOOD_A[..40], 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    // Cut inside the question name.
    assert_eq!(
        parse_answer(&GOOD_A[..16], 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    // The last byte of the name is missing.
    assert_eq!(
        parse_answer(&GOOD_A[..GOOD_A.len() - 1], 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
}

#[test]
fn wrong_identification_is_refused() {
    assert_eq!(
        parse_answer(GOOD_A, 0x4321, TYPE_A),
        Err(DnsError::Malformed)
    );
}

#[test]
fn server_failure_code_is_reported() {
    let packet = error_packet(0x6666, RCODE_SERVFAIL);
    assert_eq!(
        parse_answer(&packet, 0x6666, TYPE_A),
        Err(DnsError::ServerFailure)
    );
    assert_eq!(DnsError::ServerFailure.as_str(), "server failure");
}

#[test]
fn name_not_found_code_is_reported() {
    let packet = error_packet(0x7777, RCODE_NXDOMAIN);
    assert_eq!(
        parse_answer(&packet, 0x7777, TYPE_A),
        Err(DnsError::NameNotFound)
    );
    assert_eq!(DnsError::NameNotFound.as_str(), "name not found");
}

#[test]
fn a_question_is_not_an_answer() {
    // The same identification with the QR bit cleared is a query, not an answer.
    let mut packet = GOOD_A.to_vec();
    packet[2] = FLAG_RD;
    assert_eq!(
        parse_answer(&packet, 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    // A truncated answer is refused instead of parsed halfway.
    let mut truncated = GOOD_A.to_vec();
    truncated[2] |= 0x02;
    assert_eq!(
        parse_answer(&truncated, 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
}

#[test]
fn answer_without_a_record_for_the_question_is_refused() {
    // The question asks for AAAA, the packet carries only an A record. The
    // question type is at offset 27: twelve header bytes and the 15-byte name.
    let mut packet = GOOD_A.to_vec();
    packet[HEADER_LEN + 15..HEADER_LEN + 17].copy_from_slice(&TYPE_AAAA.to_be_bytes());
    assert_eq!(
        parse_answer(&packet, 0x1234, TYPE_AAAA),
        Err(DnsError::Malformed)
    );
}

#[test]
fn error_names_are_the_documented_ones() {
    assert_eq!(DnsError::Timeout.as_str(), "timeout");
    assert_eq!(DnsError::Malformed.as_str(), "malformed answer");
    assert_eq!(DnsError::Unavailable.as_str(), "network unavailable");
    assert_eq!(TYPE_CNAME, 5);
}

// --- Cache ----------------------------------------------------------------

#[test]
fn cache_entry_expires_with_its_ttl() {
    let mut cache = Cache::new();
    assert!(cache.insert("angel.example", TYPE_A, [10, 0, 2, 7], 2, 1_000));
    assert_eq!(cache.len(1_000), 1);
    assert_eq!(
        cache.lookup("angel.example", TYPE_A, 1_000),
        Some([10, 0, 2, 7])
    );
    // The name is compared without regard to spelling or case.
    assert_eq!(
        cache.lookup("ANGEL.example.", TYPE_A, 2_999),
        Some([10, 0, 2, 7]),
        "still valid one millisecond before the TTL runs out"
    );
    assert_eq!(cache.lookup("angel.example", TYPE_A, 3_000), None);
    assert_eq!(cache.len(3_000), 0, "the expired entry is gone");
    let stats = cache.stats(3_000);
    assert_eq!(stats.expired, 1);
    assert_eq!(stats.hits, 2);
    assert_eq!(stats.misses, 1);
}

#[test]
fn cache_holds_at_most_32_entries() {
    let mut cache = Cache::new();
    for index in 0..40u16 {
        let name = format!("host{}.example", index);
        assert!(cache.insert(&name, TYPE_A, [10, 0, 0, index as u8], 60, 0));
    }
    assert_eq!(cache.len(0), MAX_CACHE_ENTRIES);
    assert_eq!(cache.len(0), 32);
    let stats = cache.stats(0);
    assert_eq!(stats.inserts, 40);
    assert_eq!(stats.evictions, 8, "eight entries made room");
    assert_eq!(stats.entries, 32);
    // The first eight went out; the last 32 are all still there.
    assert_eq!(cache.lookup("host0.example", TYPE_A, 0), None);
    assert_eq!(
        cache.lookup("host39.example", TYPE_A, 0),
        Some([10, 0, 0, 39])
    );
}

#[test]
fn cache_replaces_the_oldest_entry() {
    let mut cache = Cache::new();
    assert!(cache.insert("long.example", TYPE_A, [10, 0, 0, 1], 3_600, 0));
    for index in 1..MAX_CACHE_ENTRIES {
        let name = format!("short{}.example", index);
        assert!(cache.insert(&name, TYPE_A, [10, 0, 0, 2], 1, 0));
    }
    assert_eq!(
        cache.lookup("long.example", TYPE_A, 500),
        Some([10, 0, 0, 1]),
        "the oldest entry survives while the table has room"
    );
    assert!(cache.insert("newest.example", TYPE_A, [10, 0, 0, 3], 60, 0));
    assert_eq!(
        cache.lookup("long.example", TYPE_A, 500),
        None,
        "the oldest insertion is replaced when the table is full"
    );
    assert_eq!(
        cache.lookup("newest.example", TYPE_A, 500),
        Some([10, 0, 0, 3])
    );
    let mut found = false;
    for index in 0..MAX_CACHE_ENTRIES {
        if let Some(entry) = cache.at(index, 1_000) {
            if entry.name == Name::parse("newest.example").expect("name") {
                assert_eq!(entry.remaining_ms, 59_000);
                found = true;
            }
        }
    }
    assert!(found, "the cache lists the remaining TTL");
}

#[test]
fn zero_ttl_is_not_cached() {
    let mut cache = Cache::new();
    assert_eq!(
        cache.insert("angel.example", TYPE_A, [10, 0, 2, 7], 0, 0),
        false
    );
    assert_eq!(cache.len(0), 0);
    assert_eq!(cache.lookup("angel.example", TYPE_A, 0), None);
    assert_eq!(cache.stats(0).zero_ttl, 1);
}

#[test]
fn cache_is_keyed_by_name_and_type() {
    let mut cache = Cache::new();
    assert!(cache.insert("angel.example", TYPE_A, [10, 0, 2, 7], 60, 0));
    assert!(cache.insert("angel.example.test", TYPE_A, [10, 0, 2, 8], 60, 0));
    assert_eq!(
        cache.lookup("angel.example", TYPE_A, 0),
        Some([10, 0, 2, 7])
    );
    assert_eq!(
        cache.lookup("angel.example.test", TYPE_A, 0),
        Some([10, 0, 2, 8])
    );
    assert_eq!(cache.lookup("angel.example", TYPE_AAAA, 0), None);
}

// --- State machine --------------------------------------------------------

#[test]
fn query_retries_twice_with_one_and_three_second_timeouts() {
    assert_eq!(ATTEMPTS, 3);
    assert_eq!(QUERY_TIMEOUT_MS, 1_000);
    assert_eq!(RETRY_TIMEOUTS_MS, [1_000, 3_000]);
    assert_eq!(TOTAL_TIMEOUT_MS, 5_000);
    let mut query = Query::new();
    assert_eq!(query.state(), ResolverState::Idle);
    assert_eq!(query.tick(0), QueryTick::Idle);
    query
        .start("angel.example", TYPE_A, 0x1234, 0)
        .expect("start");
    assert_eq!(query.tick(0), QueryTick::Send);
    query.on_sent(true, 0);
    assert_eq!(query.tick(999), QueryTick::Waiting);
    assert_eq!(query.tick(1_000), QueryTick::Send);
    assert_eq!(query.attempt(), 1);
    query.on_sent(true, 1_000);
    assert_eq!(query.tick(1_999), QueryTick::Waiting);
    assert_eq!(query.tick(2_000), QueryTick::Send);
    assert_eq!(query.attempt(), 2);
    query.on_sent(true, 2_000);
    assert_eq!(query.tick(4_999), QueryTick::Waiting);
    assert_eq!(
        query.tick(5_000),
        QueryTick::Finished(Err(DnsError::Timeout))
    );
    assert_eq!(query.state(), ResolverState::Error);
}

#[test]
fn query_accepts_a_fake_answer_and_rejects_a_pointer_loop() {
    let mut query = Query::new();
    query
        .start("angel.example", TYPE_A, 0x1234, 0)
        .expect("start");
    query.on_sent(true, 0);
    assert!(query.on_packet(GOOD_A));
    assert_eq!(query.state(), ResolverState::Done);
    match query.tick(10) {
        QueryTick::Finished(Ok(answer)) => assert_eq!(answer.address, Some([93, 184, 216, 34])),
        other => panic!("unexpected result: {other:?}"),
    }
    let mut query = Query::new();
    query.start("loop.test", TYPE_A, 0x4444, 0).expect("start");
    query.on_sent(true, 0);
    let cycle = loop_packet([0xc0, 0x1d], [0xc0, 0x1b], 2);
    assert!(query.on_packet(&cycle));
    assert_eq!(
        query.tick(10),
        QueryTick::Finished(Err(DnsError::Malformed))
    );
}
