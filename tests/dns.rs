//! Host-side tests for the DNS codec, TTL cache and query state machine.
//!
//! The kernel is `no_std` and bare metal, so this test compiles the `angeldns`
//! crate into a host binary and feeds it fake packets:
//!
//!   rustc --edition 2021 --crate-name angeldns --crate-type rlib \
//!       libs/angeldns/src/lib.rs -o build/libangeldns.rlib
//!   rustc --edition 2021 --test tests/dns.rs \
//!       --extern angeldns=build/libangeldns.rlib -o build/dns_test
//!   ./build/dns_test
//!
//! No socket, NIC or network is used. Every packet is bytes written out by hand,
//! and the retry schedule is driven by a fake millisecond clock.

use angeldns::{
    attempt_timeout_ms, build_query, parse_answer, query_id, Cache, DnsError, Name, Query,
    QueryTick, ResolverState, ATTEMPTS, HEADER_LEN, MAX_CACHE_ENTRIES, QUERY_TIMEOUT_MS,
    RETRY_TIMEOUTS_MS, TOTAL_TIMEOUT_MS, TYPE_A, TYPE_AAAA, TYPE_CNAME,
};

// --- Fake packets ---------------------------------------------------------

/// A good answer: one question, one A record, TTL 300 s, for angel.example.
const GOOD_A: &[u8] = &[
    0x12, 0x34, // identification
    0x81, 0x80, // response, RD, RA, rcode 0
    0x00, 0x01, // one question
    0x00, 0x01, // one answer
    0x00, 0x00, // no authority records
    0x00, 0x00, // no additional records
    0x05, b'a', b'n', b'g', b'e', b'l', 0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x00, 0x00,
    0x01, // type A
    0x00, 0x01, // class IN
    0xc0, 0x0c, // owner: pointer to the question name at offset 12
    0x00, 0x01, // type A
    0x00, 0x01, // class IN
    0x00, 0x00, 0x01, 0x2c, // TTL 300
    0x00, 0x04, // rdlength
    0x5d, 0xb8, 0xd8, 0x22, // 93.184.216.34
];

/// A good AAAA answer: one question, one AAAA record, TTL 600 s, for angel.example.
const GOOD_AAAA: &[u8] = &[
    0x99, 0x99, 0x81, 0x80, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x05, b'a', b'n',
    b'g', b'e', b'l', 0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x00, 0x00, 0x1c, 0x00,
    0x01, 0xc0, 0x0c, 0x00, 0x1c, 0x00, 0x01, 0x00, 0x00, 0x02, 0x58, 0x00, 0x10, 0x20, 0x01,
    0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
];

/// A CNAME chain: www.example.test -> edge.cdn.test -> 203.0.113.9.
const CNAME_CHAIN: &[u8] = &[
    0x22, 0x22, 0x81, 0x80, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x03, b'w', b'w', b'w',
    0x07, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 0x04, b't', b'e', b's', b't', 0x00, 0x00, 0x01,
    0x00, 0x01, 0xc0, 0x0c, 0x00, 0x05, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3c, 0x00, 0x0f, 0x04, b'e',
    b'd', b'g', b'e', 0x03, b'c', b'd', b'n', 0x04, b't', b'e', b's', b't', 0x00, 0xc0, 0x2e, 0x00,
    0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x1e, 0x00, 0x04, 0xcb, 0x00, 0x71, 0x09,
];

/// A compressed name that follows two pointers: a.b.test -> c.b.test -> A.
const POINTER_TWICE: &[u8] = &[
    0x33, 0x33, 0x81, 0x80, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01, b'a', 0x01, b'b',
    0x04, b't', b'e', b's', b't', 0x00, 0x00, 0x01, 0x00, 0x01, 0xc0, 0x0c, 0x00, 0x05, 0x00, 0x01,
    0x00, 0x00, 0x00, 0x05, 0x00, 0x04, 0x01, b'c', 0xc0, 0x0e, 0xc0, 0x26, 0x00, 0x01, 0x00, 0x01,
    0x00, 0x00, 0x00, 0x3c, 0x00, 0x04, 0xcb, 0x00, 0x71, 0x63,
];

fn loop_packet(first_owner: [u8; 2], second_owner: [u8; 2], answers: u16) -> Vec<u8> {
    let mut packet = vec![
        0x44,
        0x44,
        0x81,
        0x80,
        0x00,
        0x01,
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
        b'p',
        0x04,
        b't',
        b'e',
        b's',
        b't',
        0x00,
        0x00,
        0x01,
        0x00,
        0x01,
    ];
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

// --- Query and answer codec ----------------------------------------------

#[test]
fn good_answer_yields_the_address_and_ttl() {
    assert_eq!(query_id(GOOD_A), Some(0x1234));
    let answer = parse_answer(GOOD_A, 0x1234, TYPE_A).expect("good answer parses");
    assert_eq!(answer.address, Some([93, 184, 216, 34]));
    assert_eq!(answer.ttl, 300);
    assert_eq!(answer.cname_hops, 0);
    assert_eq!(
        answer.question,
        Name::parse("angel.example").expect("question name")
    );
}

#[test]
fn query_has_one_question_and_recursion_desired() {
    let mut out = [0u8; 512];
    let length = build_query("Angel.Example", TYPE_A, 0x1234, &mut out).expect("query builds");
    assert_eq!(length, HEADER_LEN + 15 + 4);
    assert_eq!(&out[0..2], &[0x12, 0x34]);
    assert_eq!(out[2], angeldns::FLAG_RD);
    assert_eq!(&out[4..6], &[0x00, 0x01]);
    assert_eq!(&out[6..12], &[0; 6]);
    assert_eq!(&out[length - 4..length - 2], &TYPE_A.to_be_bytes());
}

#[test]
fn compressed_name_follows_two_pointers() {
    let answer = parse_answer(POINTER_TWICE, 0x3333, TYPE_A).expect("compressed answer parses");
    assert_eq!(answer.address, Some([203, 0, 113, 99]));
    assert_eq!(answer.cname_hops, 1);
    let (name, next) = angeldns::read_name(POINTER_TWICE, 42).expect("owner decodes");
    assert_eq!(name, Name::parse("c.b.test").expect("name"));
    assert_eq!(next, 44, "a pointer costs two bytes");
}

#[test]
fn cname_chain_is_followed() {
    let answer = parse_answer(CNAME_CHAIN, 0x2222, TYPE_A).expect("cname chain parses");
    assert_eq!(answer.address, Some([203, 0, 113, 9]));
    assert_eq!(answer.cname_hops, 1);
    assert_eq!(answer.ttl, 30, "the address record TTL, not the alias TTL");
    assert_eq!(
        answer.question,
        Name::parse("www.example.test").expect("question name")
    );
    assert_eq!(TYPE_CNAME, 5);
}

#[test]
fn aaaa_is_parsed_but_a_query_does_not_accept_it() {
    let answer = parse_answer(GOOD_AAAA, 0x9999, TYPE_AAAA).expect("AAAA parses");
    assert_eq!(answer.address, None);
    assert_eq!(
        answer.address_v6,
        Some([
            0x20, 0x01, 0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01,
        ])
    );
    assert_eq!(answer.ttl, 600);
    assert_eq!(
        parse_answer(GOOD_AAAA, 0x9999, TYPE_A),
        Err(DnsError::Malformed)
    );
    // A truncated AAAA payload (15 bytes instead of 16) is refused.
    let mut short_aaaa = GOOD_AAAA.to_vec();
    let len = short_aaaa.len();
    short_aaaa[len - 18] = 0x00;
    short_aaaa[len - 17] = 0x0f;
    assert_eq!(
        parse_answer(&short_aaaa, 0x9999, TYPE_AAAA),
        Err(DnsError::Malformed)
    );
}

#[test]
fn aaaa_query_sets_its_own_question_type() {
    let mut out = [0u8; 512];
    let length = build_query("angel.example", TYPE_AAAA, 0x5555, &mut out).expect("query builds");
    assert_eq!(&out[length - 4..length - 2], &TYPE_AAAA.to_be_bytes());
    let mut query = Query::new();
    query
        .start("angel.example", TYPE_AAAA, 0x9999, 0)
        .expect("start");
    assert_eq!(query.qtype(), TYPE_AAAA);
    assert_eq!(query.tick(0), QueryTick::Send);
    query.on_sent(true, 0);
    assert!(query.on_packet(GOOD_AAAA));
    match query.tick(10) {
        QueryTick::Finished(Ok(answer)) => assert!(answer.address_v6.is_some()),
        other => panic!("expected AAAA answer, got {other:?}"),
    }
}

// --- Malformed input and pointer loops -----------------------------------

#[test]
fn malformed_packet_is_rejected_without_panic() {
    // Truncated header, question, record header and answer bytes.
    for length in [0usize, 2, 8, 11, 12, 16, 40, GOOD_A.len() - 1] {
        assert_eq!(
            parse_answer(&GOOD_A[..length], 0x1234, TYPE_A),
            Err(DnsError::Malformed),
            "truncated at {length} bytes"
        );
    }
    // Wrong id, question QR bit clear, and the TC bit set.
    assert_eq!(
        parse_answer(GOOD_A, 0x4321, TYPE_A),
        Err(DnsError::Malformed)
    );
    let mut not_answer = GOOD_A.to_vec();
    not_answer[2] = angeldns::FLAG_RD;
    assert_eq!(
        parse_answer(&not_answer, 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    let mut truncated_flag = GOOD_A.to_vec();
    truncated_flag[2] |= 0x02;
    assert_eq!(
        parse_answer(&truncated_flag, 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    // Record length runs past the packet.
    let mut long_rdata = GOOD_A.to_vec();
    let len = long_rdata.len();
    long_rdata[len - 6] = 0xff;
    long_rdata[len - 5] = 0xff;
    assert_eq!(
        parse_answer(&long_rdata, 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    // A bad name length (label 0x45) is rejected before it is read.
    let mut bad_label = GOOD_A.to_vec();
    bad_label[12] = 0x45;
    assert_eq!(
        parse_answer(&bad_label, 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    // A question class other than IN is refused, and so is an answer class.
    let mut wrong_class = GOOD_A.to_vec();
    wrong_class[29] = 0x00;
    wrong_class[30] = 0x03;
    assert_eq!(
        parse_answer(&wrong_class, 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
    let mut wrong_answer_class = GOOD_A.to_vec();
    wrong_answer_class[35] = 0x00;
    wrong_answer_class[36] = 0x03;
    assert_eq!(
        parse_answer(&wrong_answer_class, 0x1234, TYPE_A),
        Err(DnsError::Malformed)
    );
}

#[test]
fn pointer_loop_is_rejected() {
    // Self pointer, forward pointer, and two pointers in a cycle.
    let self_pointer = loop_packet([0xc0, 0x1b], [0xc0, 0x1b], 1);
    assert_eq!(
        parse_answer(&self_pointer, 0x4444, TYPE_A),
        Err(DnsError::Malformed)
    );
    let forward = loop_packet([0xc0, 0x30], [0xc0, 0x30], 1);
    assert_eq!(
        parse_answer(&forward, 0x4444, TYPE_A),
        Err(DnsError::Malformed)
    );
    let cycle = loop_packet([0xc0, 0x1d], [0xc0, 0x1b], 2);
    assert_eq!(
        parse_answer(&cycle, 0x4444, TYPE_A),
        Err(DnsError::Malformed)
    );
    // The same pointer decoder refuses the bad form and accepts the legal one.
    assert!(angeldns::read_name(&self_pointer, 27).is_err());
    let good = loop_packet([0xc0, 0x0c], [0, 0], 1);
    assert!(angeldns::read_name(&good, 27).is_ok());
}

#[test]
fn query_state_machine_rejects_malformed_packet_as_error() {
    let mut query = Query::new();
    query
        .start("angel.example", TYPE_A, 0x1234, 0)
        .expect("start");
    assert_eq!(query.tick(0), QueryTick::Send);
    query.on_sent(true, 0);
    assert_eq!(query.state(), ResolverState::Waiting);
    // Matching id but a truncated packet finishes in Error, not a hang.
    assert!(query.on_packet(&GOOD_A[..8]));
    assert_eq!(query.state(), ResolverState::Error);
    assert_eq!(
        query.tick(10),
        QueryTick::Finished(Err(DnsError::Malformed))
    );
    // A pointer loop with the matching id is also a clean error.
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

// --- State machine: answer, timeout and retries ---------------------------

#[test]
fn answer_moves_state_machine_to_done() {
    let mut query = Query::new();
    assert_eq!(query.state(), ResolverState::Idle);
    assert_eq!(query.tick(0), QueryTick::Idle);
    query
        .start("angel.example", TYPE_A, 0x1234, 0)
        .expect("start");
    assert_eq!(query.state(), ResolverState::Sending);
    assert_eq!(query.tick(0), QueryTick::Send);
    assert_eq!(query_id(query.query_bytes()), Some(0x1234));
    query.on_sent(true, 0);
    assert_eq!(query.state(), ResolverState::Waiting);
    // A packet with another id is ignored.
    assert!(!query.on_packet(&CNAME_CHAIN));
    assert_eq!(query.state(), ResolverState::Waiting);
    assert!(query.on_packet(GOOD_A));
    assert_eq!(query.state(), ResolverState::Done);
    match query.tick(10) {
        QueryTick::Finished(Ok(answer)) => {
            assert_eq!(answer.address, Some([93, 184, 216, 34]));
            assert_eq!(answer.ttl, 300);
        }
        other => panic!("expected a finished answer, got {other:?}"),
    }
}

#[test]
fn timeout_retries_twice_with_one_and_three_second_waits() {
    assert_eq!(ATTEMPTS, 3, "first try plus two retries");
    assert_eq!(QUERY_TIMEOUT_MS, 1_000);
    assert_eq!(RETRY_TIMEOUTS_MS, [1_000, 3_000]);
    assert_eq!(attempt_timeout_ms(0), 1_000);
    assert_eq!(attempt_timeout_ms(1), 1_000);
    assert_eq!(attempt_timeout_ms(2), 3_000);
    assert_eq!(TOTAL_TIMEOUT_MS, 5_000);

    let mut query = Query::new();
    query
        .start("angel.example", TYPE_A, 0x1234, 0)
        .expect("start");
    assert_eq!(query.tick(0), QueryTick::Send);
    query.on_sent(true, 0);
    assert_eq!(query.tick(999), QueryTick::Waiting);

    // First retry at the 1 s deadline, waiting 1 s.
    assert_eq!(query.tick(1_000), QueryTick::Send);
    assert_eq!(query.attempt(), 1);
    query.on_sent(true, 1_000);
    assert_eq!(query.tick(1_999), QueryTick::Waiting);

    // Second retry at 2 s, waiting 3 s.
    assert_eq!(query.tick(2_000), QueryTick::Send);
    assert_eq!(query.attempt(), 2);
    query.on_sent(true, 2_000);
    assert_eq!(query.tick(4_999), QueryTick::Waiting);

    // The last deadline ends in a clean timeout error.
    assert_eq!(
        query.tick(5_000),
        QueryTick::Finished(Err(DnsError::Timeout))
    );
    assert_eq!(query.state(), ResolverState::Error);
}

#[test]
fn answer_after_first_retry_succeeds() {
    let mut query = Query::new();
    query
        .start("angel.example", TYPE_A, 0x1234, 0)
        .expect("start");
    query.on_sent(true, 0);
    assert_eq!(query.tick(1_000), QueryTick::Send);
    query.on_sent(true, 1_000);
    assert!(query.on_packet(GOOD_A));
    assert_eq!(query.state(), ResolverState::Done);
}

#[test]
fn invalid_name_is_a_clean_error() {
    let mut query = Query::new();
    assert_eq!(
        query.start("angel..example", TYPE_A, 1, 0),
        Err(DnsError::InvalidName)
    );
    assert_eq!(query.state(), ResolverState::Error);
}

// --- Cache: TTL expiry, oldest replacement and listing -------------------

#[test]
fn cache_entry_expires_with_its_ttl() {
    let mut cache = Cache::new();
    assert!(cache.insert("angel.example", TYPE_A, [10, 0, 2, 7], 2, 1_000));
    assert_eq!(cache.len(1_000), 1);
    assert_eq!(
        cache.lookup("ANGEL.example.", TYPE_A, 2_999),
        Some([10, 0, 2, 7])
    );
    assert_eq!(cache.lookup("angel.example", TYPE_A, 3_000), None);
    assert_eq!(cache.len(3_000), 0);
    let stats = cache.stats(3_000);
    assert_eq!(stats.expired, 1);
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.misses, 1);
    assert!(!cache.insert("angel.example", TYPE_A, [10, 0, 2, 7], 0, 0));
}

#[test]
fn cache_replaces_oldest_and_lists_remaining_ttl() {
    let mut cache = Cache::new();
    assert!(cache.insert("old.example", TYPE_A, [10, 0, 0, 1], 3_600, 0));
    for index in 1..MAX_CACHE_ENTRIES {
        let name = format!("host{}.example", index);
        assert!(cache.insert(&name, TYPE_A, [10, 0, 0, index as u8], 60, 0));
    }
    assert_eq!(cache.len(0), MAX_CACHE_ENTRIES);
    assert_eq!(
        cache.lookup("old.example", TYPE_A, 0),
        Some([10, 0, 0, 1]),
        "the oldest entry stays while the table has room"
    );
    // The 33rd entry replaces the oldest insertion, even though its TTL is long.
    assert!(cache.insert("last.example", TYPE_A, [10, 0, 0, 99], 30, 0));
    assert_eq!(cache.len(0), MAX_CACHE_ENTRIES);
    assert_eq!(cache.lookup("old.example", TYPE_A, 0), None);
    assert_eq!(
        cache.lookup("last.example", TYPE_A, 0),
        Some([10, 0, 0, 99])
    );
    let stats = cache.stats(0);
    assert_eq!(stats.evictions, 1);
    assert_eq!(stats.inserts, MAX_CACHE_ENTRIES as u64 + 1);

    // The listing exposes the remaining TTL, not the original TTL.
    let mut found = false;
    for index in 0..MAX_CACHE_ENTRIES {
        if let Some(entry) = cache.at(index, 5_000) {
            if entry.name == Name::parse("last.example").expect("name") {
                assert_eq!(entry.address, [10, 0, 0, 99]);
                assert_eq!(entry.remaining_ms, 25_000);
                found = true;
            }
        }
    }
    assert!(found, "the newest entry is listed with its remaining TTL");

    // AAAA entries keep all 16 bytes and expose them next to the A view.
    let address_v6 = [
        0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0x50, 0x54, 0, 0xff, 0xfe, 0x12, 0x34, 0x56,
    ];
    assert!(cache.insert_v6("v6.example", address_v6, 60, 0));
    assert_eq!(cache.lookup_v6("V6.example.", 1_000), Some(address_v6));
    assert_eq!(cache.lookup("v6.example", TYPE_A, 1_000), None);
    let mut listed = false;
    for index in 0..MAX_CACHE_ENTRIES {
        if let Some(entry) = cache.at(index, 1_000) {
            if entry.name == Name::parse("v6.example").expect("name") {
                assert_eq!(entry.qtype, TYPE_AAAA);
                assert_eq!(entry.address_v6, Some(address_v6));
                listed = true;
            }
        }
    }
    assert!(listed, "AAAA cache entry is listed with the full address");
    assert!(!cache.insert_v6("v6.example", address_v6, 0, 0));
    let mut text = [0u8; 64];
    let len = Name::parse("last.example")
        .expect("name")
        .write_text(&mut text)
        .expect("name fits");
    assert_eq!(&text[..len], b"last.example");
}
